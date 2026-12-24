//! What some users, hosts or addresses did (`security_entity_activity`) (`#16084`).

use super::change_rollback::parse_ch_timestamp;
use super::*;
use crate::agentic::ToolExecutionOutcome;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

const MAX_ENTITY_ACTIVITY_VALUES: usize = 25;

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

impl PgClickHouseToolExecutor {
    // ========================================================================
    // SIEM Security Events Handlers
    // ========================================================================

    /// What each of the users, hosts and addresses named did in the last hours
    /// (`security_entity_activity`).
    pub(super) async fn tool_security_entity_activity(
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
}
