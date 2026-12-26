//! Real ClickHouse handlers for SIEM security events (`search_security_events`,
//! `security_event_summary`, `security_entity_activity`) and hour-of-week metric baseline
//! anomaly detection (`baseline_anomaly`) (`#16084`).

use super::rollback_and_code_writes::parse_ch_timestamp;
use super::*;
use crate::agentic::ToolExecutionOutcome;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Timelike, Utc};
use ou_model_hooks::metric_name::stored_metric_name;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Copy)]
struct BaselineStats {
    sample_count: u64,
    mean: f64,
    stddev: f64,
    median: Option<f64>,
    p95: Option<f64>,
}

const BASELINE_CURRENT_WINDOW_MINUTES: i64 = 15;
const MIN_BASELINE_SAMPLES: u64 = 2;
const MAX_ENTITY_ACTIVITY_VALUES: usize = 25;

fn json_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().map(|f| f.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn json_f64(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn ocsf_severity_label(id: i64) -> &'static str {
    match id {
        6 => "Fatal",
        5 => "Critical",
        4 => "High",
        3 => "Medium",
        2 => "Low",
        1 => "Informational",
        _ => "Unknown",
    }
}

fn parse_string_list_or_single(args: &Value, plural: &str, singular: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = args.get(plural).and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.push(s.to_string());
            }
        }
    }
    if out.is_empty() {
        if let Some(s) = arg_str(args, singular) {
            out.push(s.to_string());
        }
    }
    out
}

/// Computes hour-of-week (`0..167`, Sunday 00:00 UTC = 0) matching Node's `computeHourOfWeek`.
fn compute_hour_of_week(ts: DateTime<Utc>) -> u32 {
    let sun0 = ts.weekday().num_days_from_sunday();
    sun0 * 24 + ts.hour()
}

impl PgClickHouseToolExecutor {
    // ========================================================================
    // SIEM Security Events Handlers
    // ========================================================================

    /// Real ClickHouse handlers for `search_security_events`, `security_event_summary`, and
    /// `security_entity_activity` honoring every filter parameter (`#16084`).
    pub(super) async fn tool_ch_security_events(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        match tool_name {
            "search_security_events" => self.tool_search_security_events(args).await,
            "security_event_summary" => self.tool_security_event_summary(args).await,
            "security_entity_activity" => self.tool_security_entity_activity(args).await,
            other => Err(format!("Unknown security event tool '{other}'.")),
        }
    }

    async fn tool_search_security_events(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 50);
        let (start, end) = ch_time_window(args, 24 * 60);
        let mut conds = vec![
            format!("time >= parseDateTime64BestEffort('{}')", ch_escape(&start)),
            format!("time <= parseDateTime64BestEffort('{}')", ch_escape(&end)),
        ];

        let severities = parse_string_list_or_single(args, "severityNames", "severity");
        if !severities.is_empty() {
            let list: Vec<String> = severities
                .iter()
                .map(|s| format!("'{}'", ch_escape(s)))
                .collect();
            conds.push(format!("severityName IN ({})", list.join(", ")));
        }
        let classes = parse_string_list_or_single(args, "classNames", "className");
        if !classes.is_empty() {
            let list: Vec<String> = classes
                .iter()
                .map(|s| format!("'{}'", ch_escape(s)))
                .collect();
            conds.push(format!("className IN ({})", list.join(", ")));
        }
        if let Some(msg) = arg_str(args, "messageSearchText").or_else(|| arg_str(args, "query")) {
            conds.push(format!(
                "positionCaseInsensitive(message, '{}') > 0",
                ch_escape(msg)
            ));
        }
        if let Some(user) = arg_str(args, "principalUser").or_else(|| arg_str(args, "user")) {
            conds.push(format!("principalUser = '{}'", ch_escape(user)));
        }
        if let Some(host) = arg_str(args, "principalHost").or_else(|| arg_str(args, "host")) {
            conds.push(format!("principalHost = '{}'", ch_escape(host)));
        }
        if let Some(ip) = arg_str(args, "principalIp").or_else(|| arg_str(args, "ip")) {
            conds.push(format!("principalIp = '{}'", ch_escape(ip)));
        }
        if let Some(obs) = arg_str(args, "observable").or_else(|| arg_str(args, "entity")) {
            let esc = ch_escape(obs);
            conds.push(format!(
                "(has(observables, '{esc}') OR principalUser = '{esc}' OR principalHost = '{esc}' OR principalIp = '{esc}' OR targetUser = '{esc}' OR targetHost = '{esc}' OR targetIp = '{esc}')"
            ));
        }
        if let Some(proc_name) = arg_str(args, "processName") {
            let esc = ch_escape(proc_name);
            conds.push(format!(
                "(positionCaseInsensitive(processName, '{esc}') > 0 OR positionCaseInsensitive(principalProcess, '{esc}') > 0)"
            ));
        }
        if let Some(cmd) = arg_str(args, "commandLineSearchText") {
            conds.push(format!(
                "positionCaseInsensitive(processCommandLine, '{}') > 0",
                ch_escape(cmd)
            ));
        }

        let query = ChSelectQuery::new(
            "time, severityName, className, activityName, statusName, message, \
             principalUser, principalHost, principalIp, principalProcess, \
             processName, processPath, processCommandLine, \
             parentProcessName, targetUser, targetHost, targetIp, targetPort, targetResource, \
             vendorName, ruleName, mitreTechniques, traceId, requestOutcome",
            "SecurityEventItemV1",
            conds,
            format!("ORDER BY time DESC LIMIT {limit}"),
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "events": rows, "count": n }), n))
    }

    async fn tool_security_event_summary(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 50, 200);
        let (start, end) = ch_time_window(args, 24 * 60);
        let mut conds = vec![
            format!("time >= parseDateTime64BestEffort('{}')", ch_escape(&start)),
            format!("time <= parseDateTime64BestEffort('{}')", ch_escape(&end)),
        ];
        if let Some(obs) = arg_str(args, "observable").or_else(|| arg_str(args, "entity")) {
            let esc = ch_escape(obs);
            conds.push(format!(
                "(has(observables, '{esc}') OR principalUser = '{esc}' OR principalHost = '{esc}' OR principalIp = '{esc}' OR targetUser = '{esc}' OR targetHost = '{esc}' OR targetIp = '{esc}')"
            ));
        }
        let severities = parse_string_list_or_single(args, "severityNames", "severity");
        if !severities.is_empty() {
            let list: Vec<String> = severities
                .iter()
                .map(|s| format!("'{}'", ch_escape(s)))
                .collect();
            conds.push(format!("severityName IN ({})", list.join(", ")));
        }
        let classes = parse_string_list_or_single(args, "classNames", "className");
        if !classes.is_empty() {
            let list: Vec<String> = classes
                .iter()
                .map(|s| format!("'{}'", ch_escape(s)))
                .collect();
            conds.push(format!("className IN ({})", list.join(", ")));
        }
        let query = ChSelectQuery::new(
            "className, severityName, count() AS count",
            "SecurityEventItemV1",
            conds,
            format!("GROUP BY className, severityName ORDER BY count DESC LIMIT {limit}"),
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "events": rows, "summary": rows, "count": n }),
            n,
        ))
    }

    async fn tool_security_entity_activity(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let mut values = parse_string_list_or_single(args, "values", "value");
        if values.is_empty() {
            if let Some(v) = arg_str(args, "entity").or_else(|| arg_str(args, "observable")) {
                values.push(v.to_string());
            }
        }
        let mut unique_values = Vec::new();
        for v in values {
            if v.len() <= 2048
                && !unique_values
                    .iter()
                    .any(|u: &String| u.eq_ignore_ascii_case(&v))
            {
                unique_values.push(v);
                if unique_values.len() >= MAX_ENTITY_ACTIVITY_VALUES {
                    break;
                }
            }
        }
        if unique_values.is_empty() {
            return Err(
                "values is required: the users, hosts, or IP addresses to inspect.".to_string(),
            );
        }

        let hours = args
            .get("hours")
            .and_then(Value::as_f64)
            .map(|h| (h.round() as i64).clamp(1, 30 * 24))
            .unwrap_or(24);
        let end = Utc::now();
        let start = end - ChronoDuration::hours(hours);
        let quoted_vals: Vec<String> = unique_values
            .iter()
            .map(|v| format!("'{}'", ch_escape(v)))
            .collect();
        let in_list = quoted_vals.join(", ");

        let query = ChSelectQuery::new(
            "time, className, severityId, severityName, ruleName, \
             principalUser, principalHost, principalIp, \
             targetUser, targetHost, targetIp, observables",
            "SecurityEventItemV1",
            vec![
                format!(
                    "time >= parseDateTime64BestEffort('{}')",
                    ch_escape(&start.to_rfc3339())
                ),
                format!(
                    "time <= parseDateTime64BestEffort('{}')",
                    ch_escape(&end.to_rfc3339())
                ),
                format!(
                    "(hasAny(observables, [{in_list}]) \
                      OR principalUser IN ({in_list}) \
                      OR principalHost IN ({in_list}) \
                      OR principalIp IN ({in_list}) \
                      OR targetUser IN ({in_list}) \
                      OR targetHost IN ({in_list}) \
                      OR targetIp IN ({in_list}))"
                ),
            ],
            "ORDER BY time DESC LIMIT 2000",
        );
        let rows = self.run_ch_select(&query).await?;

        #[derive(Default)]
        struct EntityStats {
            events: u64,
            findings: u64,
            max_severity_id: i64,
            first_seen: Option<DateTime<Utc>>,
            last_seen: Option<DateTime<Utc>>,
            classes: BTreeMap<String, u64>,
        }
        let mut stats: HashMap<String, EntityStats> = HashMap::new();
        for row in &rows {
            let mut row_entities: HashSet<String> = HashSet::new();
            for col in [
                "principalUser",
                "principalHost",
                "principalIp",
                "targetUser",
                "targetHost",
                "targetIp",
            ] {
                if let Some(s) = row
                    .get(col)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    row_entities.insert(s.to_ascii_lowercase());
                }
            }
            if let Some(obs) = row.get("observables").and_then(Value::as_array) {
                for item in obs {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        row_entities.insert(s.to_ascii_lowercase());
                    }
                }
            }
            let ts = row
                .get("time")
                .and_then(Value::as_str)
                .and_then(parse_ch_timestamp);
            let sev_id = row
                .get("severityId")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0);
            let class_name = row
                .get("className")
                .and_then(Value::as_str)
                .unwrap_or("Base Event")
                .to_string();
            let is_finding = class_name.eq_ignore_ascii_case("Detection Finding")
                || row
                    .get("ruleName")
                    .and_then(Value::as_str)
                    .is_some_and(|r| !r.trim().is_empty());

            for wanted in &unique_values {
                let key = wanted.to_ascii_lowercase();
                if row_entities.contains(&key) {
                    let st = stats.entry(key).or_default();
                    st.events += 1;
                    if is_finding {
                        st.findings += 1;
                    }
                    if sev_id > st.max_severity_id {
                        st.max_severity_id = sev_id;
                    }
                    if let Some(t) = ts {
                        st.first_seen = Some(match st.first_seen {
                            Some(cur) => cur.min(t),
                            None => t,
                        });
                        st.last_seen = Some(match st.last_seen {
                            Some(cur) => cur.max(t),
                            None => t,
                        });
                    }
                    *st.classes.entry(class_name.clone()).or_default() += 1;
                }
            }
        }

        let activity: Vec<Value> = unique_values
            .iter()
            .map(|val| {
                let key = val.to_ascii_lowercase();
                match stats.get(&key) {
                    Some(st) => json!({
                        "value": val,
                        "events": st.events,
                        "findings": st.findings,
                        "worstSeverity": ocsf_severity_label(st.max_severity_id),
                        "firstSeen": st.first_seen.map(|t| t.to_rfc3339()),
                        "lastSeen": st.last_seen.map(|t| t.to_rfc3339()),
                        "classes": st.classes,
                    }),
                    None => json!({
                        "value": val,
                        "events": 0,
                        "findings": 0,
                        "note": "not seen in window",
                    }),
                }
            })
            .collect();
        let active_count = stats.len();
        Ok(json_outcome(
            json!({
                "windowHours": hours,
                "startTime": start.to_rfc3339(),
                "endTime": end.to_rfc3339(),
                "activity": activity,
                "events": activity,
                "count": active_count,
            }),
            active_count,
        ))
    }

    // ========================================================================
    // Baseline Anomaly Detection Handler
    // ========================================================================

    /// Real `baseline_anomaly`: compares recent metric values against the learned hour-of-week
    /// (`MetricBaselineHourly`) or rolling historical (`MetricItemV3`) baseline using sigma bands
    /// (`Low` = 4σ, `Medium` = 3σ, `High` = 2σ), enforcing `telemetry_scopes` (`#16084`).
    pub(super) async fn tool_ch_baseline_anomaly(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(metric_name) = arg_str(args, "metricName") else {
            return Err(
                "metricName is required. Use lookup_context with type 'metricNames' to discover metric names."
                    .to_string(),
            );
        };
        let stored_name = stored_metric_name(metric_name);
        let entity_id = super::action_tools::opt_arg_uuid(args, "entityId")?;

        let sensitivity = arg_str(args, "sensitivity").unwrap_or("Medium");
        let sigma: f64 = match sensitivity {
            "Low" => 4.0,
            "Medium" => 3.0,
            "High" => 2.0,
            other => {
                return Err(format!(
                    "Invalid sensitivity: {other}. Must be Low, Medium or High."
                ));
            }
        };

        let at_time = match arg_str(args, "atTime") {
            Some(raw) => DateTime::parse_from_rfc3339(raw)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|_| {
                    format!(
                        "atTime \"{raw}\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T14:00:00Z)."
                    )
                })?,
            None => Utc::now(),
        };
        let window_days = args
            .get("windowDays")
            .and_then(Value::as_i64)
            .unwrap_or(14)
            .clamp(7, 90);

        // Enforce telemetry scope just like Node's MetricTools.ts: scoped users must pass a
        // readable entityId rather than reading a project-wide baseline.
        if let Some(scopes) = &self.telemetry_scopes {
            let scope = scopes
                .get("MetricItemV3")
                .ok_or_else(|| TELEMETRY_NOT_HELD_MESSAGE.to_string())?;
            if !scope.is_project_wide() && entity_id.is_none() {
                return Err(
                    "Your telemetry access is scoped to specific services, so a project-wide baseline is not available. Pass entityId set to the OneUptime ID of a service you can read."
                        .to_string(),
                );
            }
        }

        let current_start = at_time - ChronoDuration::minutes(BASELINE_CURRENT_WINDOW_MINUTES);
        let mut current_conds = vec![
            format!("name = '{}'", ch_escape(&stored_name)),
            format!(
                "time >= parseDateTime64BestEffort('{}')",
                ch_escape(&current_start.to_rfc3339())
            ),
            format!(
                "time <= parseDateTime64BestEffort('{}')",
                ch_escape(&at_time.to_rfc3339())
            ),
        ];
        if let Some(id) = entity_id {
            current_conds.push(format!("primaryEntityId = '{id}'"));
        }
        let current_query = ChSelectQuery::new(
            "name, avg(value) AS recentAvg, max(value) AS recentMax, count() AS samples",
            "MetricItemV3",
            current_conds,
            "GROUP BY name LIMIT 10",
        );
        let current_rows = self.run_ch_select(&current_query).await?;
        let current_value = current_rows
            .first()
            .and_then(|r| json_f64(r.get("recentAvg")));

        // 1. Query learned hour-of-week aggregates from MetricBaselineHourly (if populated).
        let hour_of_week = compute_hour_of_week(at_time);
        let baseline_start = at_time - ChronoDuration::days(window_days);
        let mut hourly_conds = vec![
            format!("name = '{}'", ch_escape(&stored_name)),
            format!("hourOfWeek = {hour_of_week}"),
            format!(
                "day >= parseDateTimeBestEffort('{}')",
                ch_escape(&baseline_start.format("%Y-%m-%d 00:00:00").to_string())
            ),
            format!(
                "day < parseDateTimeBestEffort('{}')",
                ch_escape(&at_time.format("%Y-%m-%d 00:00:00").to_string())
            ),
        ];
        if let Some(id) = entity_id {
            hourly_conds.push(format!("primaryEntityId = '{id}'"));
        }
        let hourly_query = ChSelectQuery::new(
            "countMerge(sampleCountState) AS sampleCount, \
             avgMerge(meanState) AS meanVal, \
             stddevPopMerge(stddevState) AS stddevVal, \
             quantileBFloat16Merge(0.5)(medianState) AS medianVal, \
             quantileBFloat16Merge(0.95)(p95State) AS p95Val",
            "MetricBaselineHourly",
            hourly_conds,
            "",
        )
        .with_scope_table("MetricItemV3");

        let mut baseline_source = "MetricBaselineHourly";
        let mut baseline_stats: Option<BaselineStats> = None;
        match self.run_ch_select(&hourly_query).await {
            Ok(rows) => {
                if let Some(r) = rows.first() {
                    let cnt = json_u64(r.get("sampleCount"));
                    if cnt >= MIN_BASELINE_SAMPLES {
                        if let (Some(mean), Some(sd)) =
                            (json_f64(r.get("meanVal")), json_f64(r.get("stddevVal")))
                        {
                            baseline_stats = Some(BaselineStats {
                                sample_count: cnt,
                                mean,
                                stddev: sd,
                                median: json_f64(r.get("medianVal")),
                                p95: json_f64(r.get("p95Val")),
                            });
                        }
                    }
                }
            }
            Err(err) if err.contains("UNKNOWN_TABLE") || err.contains("doesn't exist") => {
                // Subset ClickHouse schema without the optional hourly baseline MV: fall back to MetricItemV3.
            }
            Err(err) => return Err(err),
        }

        // 2. Fallback to rolling historical MetricItemV3 prior to the current observation window.
        if baseline_stats.is_none() {
            baseline_source = "MetricItemV3";
            let mut hist_conds = vec![
                format!("name = '{}'", ch_escape(&stored_name)),
                format!(
                    "time >= parseDateTime64BestEffort('{}')",
                    ch_escape(&baseline_start.to_rfc3339())
                ),
                format!(
                    "time < parseDateTime64BestEffort('{}')",
                    ch_escape(&current_start.to_rfc3339())
                ),
            ];
            if let Some(id) = entity_id {
                hist_conds.push(format!("primaryEntityId = '{id}'"));
            }
            let hist_query = ChSelectQuery::new(
                "count() AS sampleCount, \
                 avg(value) AS meanVal, \
                 stddevPop(value) AS stddevVal, \
                 quantile(0.5)(value) AS medianVal, \
                 quantile(0.95)(value) AS p95Val",
                "MetricItemV3",
                hist_conds,
                "",
            );
            let rows = self.run_ch_select(&hist_query).await?;
            if let Some(r) = rows.first() {
                let cnt = json_u64(r.get("sampleCount"));
                if cnt >= MIN_BASELINE_SAMPLES {
                    if let (Some(mean), Some(sd)) =
                        (json_f64(r.get("meanVal")), json_f64(r.get("stddevVal")))
                    {
                        baseline_stats = Some(BaselineStats {
                            sample_count: cnt,
                            mean,
                            stddev: sd,
                            median: json_f64(r.get("medianVal")),
                            p95: json_f64(r.get("p95Val")),
                        });
                    }
                }
            }
        }

        let obs_count = current_rows.len();
        let Some(BaselineStats {
            sample_count,
            mean,
            stddev,
            median,
            p95,
        }) = baseline_stats
        else {
            return Ok(json_outcome(
                json!({
                    "metricName": metric_name,
                    "entityId": entity_id.map(|u| u.to_string()),
                    "evaluatedAt": at_time.to_rfc3339(),
                    "hourOfWeek": hour_of_week,
                    "windowDays": window_days,
                    "sensitivity": sensitivity,
                    "sigmaThreshold": sigma,
                    "currentValue": current_value,
                    "verdict": "insufficient baseline data",
                    "isAnomalous": false,
                    "baselineSampleCount": 0,
                    "observations": current_rows,
                    "count": obs_count,
                }),
                obs_count,
            ));
        };

        let expected_low = mean - sigma * stddev;
        let expected_high = mean + sigma * stddev;
        let (verdict, is_anomalous, z_score): (&str, bool, Option<f64>) = match current_value {
            None => (
                "no data points in recent window — the metric may have stopped reporting",
                false,
                None,
            ),
            Some(_curr) if stddev <= 0.0 => {
                ("cannot judge — baseline has zero variance", false, None)
            }
            Some(curr) => {
                let z = (curr - mean) / stddev;
                if curr > expected_high {
                    ("anomalous — above expected range", true, Some(z))
                } else if curr < expected_low {
                    ("anomalous — below expected range", true, Some(z))
                } else {
                    ("normal — within expected range", false, Some(z))
                }
            }
        };

        Ok(json_outcome(
            json!({
                "metricName": metric_name,
                "entityId": entity_id.map(|u| u.to_string()),
                "evaluatedAt": at_time.to_rfc3339(),
                "hourOfWeek": hour_of_week,
                "windowDays": window_days,
                "sensitivity": sensitivity,
                "sigmaThreshold": sigma,
                "baselineSource": baseline_source,
                "baselineSampleCount": sample_count,
                "baselineMean": mean,
                "baselineStddev": stddev,
                "baselineMedian": median,
                "baselineP95": p95,
                "expectedLow": expected_low,
                "expectedHigh": expected_high,
                "currentValue": current_value,
                "zScore": z_score,
                "isAnomalous": is_anomalous,
                "verdict": verdict,
                "observations": current_rows,
                "count": obs_count,
            }),
            obs_count.max(1),
        ))
    }
}
