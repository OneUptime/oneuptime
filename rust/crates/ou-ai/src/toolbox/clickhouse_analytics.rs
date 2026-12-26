//! Real ClickHouse handlers for continuous profiling (`get_profile_hotspots`, `compare_profiles`,
//! `get_profile_function`), SIEM security events (`search_security_events`,
//! `security_event_summary`, `security_entity_activity`), and hour-of-week metric baseline
//! anomaly detection (`baseline_anomaly`) (`#16084`).

use super::rollback_and_code_writes::parse_ch_timestamp;
use super::*;
use crate::agentic::ToolExecutionOutcome;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Timelike, Utc};
use ou_model_hooks::metric_name::stored_metric_name;
use ou_telemetry::profile_frames::{frame_origin, FrameOrigin};
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};

type ComparisonWindows = (DateTime<Utc>, DateTime<Utc>, DateTime<Utc>, DateTime<Utc>);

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

// ============================================================================
// Continuous Profiling Helpers & Handlers
// ============================================================================

#[derive(Debug, Clone)]
struct ParsedFrame {
    function_name: String,
    file_name: String,
    line_number: i64,
    origin: FrameOrigin,
}

#[derive(Debug, Clone)]
struct FunctionAccum {
    function_name: String,
    file_name: String,
    line_number: i64,
    origin: FrameOrigin,
    self_value: u64,
    total_value: u64,
    own_value: u64,
}

impl FunctionAccum {
    fn from_frame(frame: &ParsedFrame) -> Self {
        Self {
            function_name: frame.function_name.clone(),
            file_name: frame.file_name.clone(),
            line_number: frame.line_number,
            origin: frame.origin,
            self_value: 0,
            total_value: 0,
            own_value: 0,
        }
    }
}

fn parse_profile_frame(raw: &str, frame_type: &str) -> ParsedFrame {
    let trimmed = raw.trim();
    let (function_name, file_name, line_number) = if let Some((func, loc)) = trimmed.split_once('@')
    {
        if let Some((file, line_str)) = loc.rsplit_once(':') {
            let line = line_str.parse::<i64>().unwrap_or(0);
            (func.trim().to_string(), file.trim().to_string(), line)
        } else {
            (func.trim().to_string(), loc.trim().to_string(), 0)
        }
    } else {
        (trimmed.to_string(), String::new(), 0)
    };
    let origin = frame_origin(&file_name, &function_name, frame_type);
    ParsedFrame {
        function_name,
        file_name,
        line_number,
        origin,
    }
}

fn origin_str(origin: FrameOrigin) -> &'static str {
    origin.describe()
}

fn profile_type_filter_sql(raw: Option<&str>) -> Option<String> {
    let sel = raw?.trim();
    if sel.is_empty() {
        return None;
    }
    let patterns: Option<&[&str]> = match sel.to_ascii_lowercase().as_str() {
        "cpu" => Some(&["cpu", "samples", "itimer"]),
        "wall" => Some(&["wall", "delay"]),
        "memory" => Some(&["inuse_space", "inuse_objects", "heap", "memory"]),
        "allocations" | "alloc" => Some(&["alloc_space", "alloc_objects", "alloc"]),
        "locks" | "mutex" | "contention" => Some(&["mutex", "block", "contention", "lock"]),
        "goroutines" | "threads" => Some(&["goroutine", "thread"]),
        _ => None,
    };
    if let Some(list) = patterns {
        let clauses: Vec<String> = list
            .iter()
            .map(|p| {
                format!(
                    "positionCaseInsensitive(profileType, '{}') > 0",
                    ch_escape(p)
                )
            })
            .collect();
        Some(format!("({})", clauses.join(" OR ")))
    } else {
        Some(format!("profileType = '{}'", ch_escape(sel)))
    }
}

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

fn aggregate_profile_samples(rows: &[Value]) -> (u64, HashMap<(String, String), FunctionAccum>) {
    let mut window_total: u64 = 0;
    let mut by_fn: HashMap<(String, String), FunctionAccum> = HashMap::new();

    for row in rows {
        let value = json_u64(row.get("sampleValue").or_else(|| row.get("value")));
        if value == 0 {
            continue;
        }
        let Some(stack_arr) = row.get("stacktrace").and_then(Value::as_array) else {
            continue;
        };
        if stack_arr.is_empty() {
            continue;
        }
        window_total = window_total.saturating_add(value);
        let types_arr = row.get("frameTypes").and_then(Value::as_array);
        let frames: Vec<ParsedFrame> = stack_arr
            .iter()
            .enumerate()
            .filter_map(|(idx, f)| {
                let raw = f.as_str()?;
                let ftype = types_arr
                    .and_then(|arr| arr.get(idx))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Some(parse_profile_frame(raw, ftype))
            })
            .collect();
        if frames.is_empty() {
            continue;
        }

        // Leaf frame (index 0) gets self_value.
        let leaf = &frames[0];
        let leaf_key = (leaf.function_name.clone(), leaf.file_name.clone());
        let leaf_entry = by_fn
            .entry(leaf_key)
            .or_insert_with(|| FunctionAccum::from_frame(leaf));
        leaf_entry.self_value = leaf_entry.self_value.saturating_add(value);

        // First own-code frame from leaf gets own_value (time a change to own code can win back).
        if let Some(first_own) = frames.iter().find(|f| f.origin == FrameOrigin::Own) {
            let own_key = (first_own.function_name.clone(), first_own.file_name.clone());
            let own_entry = by_fn
                .entry(own_key)
                .or_insert_with(|| FunctionAccum::from_frame(first_own));
            own_entry.own_value = own_entry.own_value.saturating_add(value);
        }

        // Every unique (function, file) in the stack gets total_value once per sample.
        let mut seen = HashSet::new();
        for frame in &frames {
            let key = (frame.function_name.clone(), frame.file_name.clone());
            if seen.insert(key.clone()) {
                let entry = by_fn
                    .entry(key)
                    .or_insert_with(|| FunctionAccum::from_frame(frame));
                entry.total_value = entry.total_value.saturating_add(value);
            }
        }
    }

    (window_total, by_fn)
}

fn pct(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        ((part as f64) * 10000.0 / (total as f64)).round() / 100.0
    }
}

fn parse_comparison_windows(args: &Value) -> Result<ComparisonWindows, String> {
    if let Some(change_raw) = arg_str(args, "changeTime") {
        let change_dt = DateTime::parse_from_rfc3339(change_raw)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| {
                format!("changeTime \"{change_raw}\" is not a valid ISO 8601 timestamp.")
            })?;
        let window_mins = args
            .get("windowMinutes")
            .and_then(Value::as_i64)
            .unwrap_or(60)
            .clamp(1, 1440);
        let delta = ChronoDuration::minutes(window_mins);
        return Ok((change_dt - delta, change_dt, change_dt, change_dt + delta));
    }
    let now = Utc::now();
    let after_end = arg_str(args, "afterEndTime")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(now);
    let after_start = arg_str(args, "afterStartTime")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(after_end - ChronoDuration::hours(1));
    if after_start >= after_end {
        return Err("afterStartTime must be before afterEndTime.".to_string());
    }
    let span = after_end - after_start;
    let before_end = arg_str(args, "beforeEndTime")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(after_start);
    let before_start = arg_str(args, "beforeStartTime")
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(before_end - span);
    if before_start >= before_end {
        return Err("beforeStartTime must be before beforeEndTime.".to_string());
    }
    Ok((before_start, before_end, after_start, after_end))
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
    async fn fetch_profile_sample_groups(
        &self,
        start_iso: &str,
        end_iso: &str,
        service_id: Option<&str>,
        profile_type: Option<&str>,
    ) -> Result<Vec<Value>, String> {
        let mut conds = vec![
            format!(
                "time >= parseDateTime64BestEffort('{}')",
                ch_escape(start_iso)
            ),
            format!(
                "time <= parseDateTime64BestEffort('{}')",
                ch_escape(end_iso)
            ),
        ];
        if let Some(svc) = service_id {
            conds.push(format!("primaryEntityId = '{}'", ch_escape(svc)));
        }
        if let Some(pt_cond) = profile_type_filter_sql(profile_type) {
            conds.push(pt_cond);
        }
        let query = ChSelectQuery::new(
            "stacktrace, stacktraceHash, any(frameTypes) AS frameTypes, sum(value) AS sampleValue",
            "ProfileSampleItemV3",
            conds,
            "GROUP BY stacktrace, stacktraceHash ORDER BY sampleValue DESC LIMIT 2000",
        )
        .with_scope_table("ProfileItemV3");
        let mut rows = self.run_ch_select(&query).await?;
        self.hydrate_frameless_profile_rows(&mut rows).await;
        Ok(rows)
    }

    /// Hydrates frameless `ProfileSampleItemV3` rows (`stacktrace = []` with non-empty
    /// `stacktraceHash`) from `ProfileStackV1` (`#16583`, matching `ProfileAggregationService`
    /// and `ou-analytics-api/src/pprof.rs`).
    async fn hydrate_frameless_profile_rows(&self, rows: &mut [Value]) {
        const MAX_STACKS_PER_LOOKUP: usize = 500;
        let Some(ch) = &self.clickhouse else {
            return;
        };

        let mut frameless: Vec<(usize, String)> = Vec::new();
        let mut unique_hashes: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        for (idx, row) in rows.iter().enumerate() {
            let Some(obj) = row.as_object() else {
                continue;
            };
            let has_frames = obj
                .get("stacktrace")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty());
            if has_frames {
                continue;
            }
            let Some(hash) = obj
                .get("stacktraceHash")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let hash_owned = hash.to_string();
            if seen.insert(hash_owned.clone()) {
                unique_hashes.push(hash_owned.clone());
            }
            frameless.push((idx, hash_owned));
        }

        if frameless.is_empty() {
            return;
        }

        let project_escaped = ch_escape(&self.caller.project_id.to_string());
        let mut resolved: HashMap<String, Vec<Value>> = HashMap::new();
        for chunk in unique_hashes.chunks(MAX_STACKS_PER_LOOKUP) {
            let in_list = chunk
                .iter()
                .map(|h| format!("'{}'", ch_escape(h)))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT stacktraceHash, any(stacktrace) AS stacktrace \
                 FROM ProfileStackV1 \
                 WHERE projectId = '{project_escaped}' \
                   AND stacktraceHash IN ({in_list}) \
                 GROUP BY stacktraceHash"
            );
            match ch.query_json_rows(&sql).await {
                Ok(stack_rows) => {
                    for srow in stack_rows {
                        let Some(sobj) = srow.as_object() else {
                            continue;
                        };
                        let Some(hash) = sobj.get("stacktraceHash").and_then(Value::as_str) else {
                            continue;
                        };
                        if let Some(frames) = sobj.get("stacktrace").and_then(Value::as_array) {
                            if !frames.is_empty() {
                                resolved.insert(hash.to_string(), frames.clone());
                            }
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        project_id = %self.caller.project_id,
                        "ProfileStackV1 hydration lookup failed; leaving frameless samples empty"
                    );
                }
            }
        }

        for (idx, hash) in frameless {
            if let Some(frames) = resolved.get(&hash) {
                if let Some(obj) = rows[idx].as_object_mut() {
                    obj.insert("stacktrace".to_string(), Value::Array(frames.clone()));
                }
            }
        }
    }

    /// Real ClickHouse handlers for `get_profile_hotspots`, `compare_profiles`, and
    /// `get_profile_function` (`#16084`).
    pub(super) async fn tool_ch_profiles(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        match tool_name {
            "get_profile_hotspots" => self.tool_profile_hotspots(args).await,
            "compare_profiles" => self.tool_compare_profiles(args).await,
            "get_profile_function" => self.tool_profile_function(args).await,
            other => Err(format!("Unknown profile tool '{other}'.")),
        }
    }

    async fn tool_profile_hotspots(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 10, 25) as usize;
        let (start, end) = ch_time_window(args, 60);
        let service_id = arg_str(args, "serviceId");
        let profile_type = arg_str(args, "profileType");
        let only_own_code = args
            .get("onlyOwnCode")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let sample_rows = self
            .fetch_profile_sample_groups(&start, &end, service_id, profile_type)
            .await?;
        let (window_total, by_fn) = aggregate_profile_samples(&sample_rows);

        if window_total == 0 {
            // Fall back to `ProfileItemV3` header summary when only profile headers exist.
            let mut conds = vec![
                format!(
                    "startTime >= parseDateTime64BestEffort('{}')",
                    ch_escape(&start)
                ),
                format!(
                    "startTime <= parseDateTime64BestEffort('{}')",
                    ch_escape(&end)
                ),
            ];
            if let Some(svc) = service_id {
                conds.push(format!("primaryEntityId = '{}'", ch_escape(svc)));
            }
            if let Some(pt_cond) = profile_type_filter_sql(profile_type) {
                conds.push(pt_cond);
            }
            let query = ChSelectQuery::new(
                "profileType, primaryEntityId AS serviceId, count() AS profileCount",
                "ProfileItemV3",
                conds,
                format!("GROUP BY profileType, primaryEntityId LIMIT {limit}"),
            );
            let rows = self.run_ch_select(&query).await?;
            let n = rows.len();
            return Ok(json_outcome(
                json!({
                    "tool": "get_profile_hotspots",
                    "windowTotal": 0,
                    "hotspots": [],
                    "profiles": rows,
                    "count": n,
                }),
                n,
            ));
        }

        let mut items: Vec<FunctionAccum> = by_fn
            .into_values()
            .filter(|f| !only_own_code || f.origin == FrameOrigin::Own)
            .collect();
        if only_own_code {
            items.sort_by(|a, b| {
                b.own_value
                    .cmp(&a.own_value)
                    .then(b.total_value.cmp(&a.total_value))
            });
        } else {
            items.sort_by(|a, b| {
                b.self_value
                    .cmp(&a.self_value)
                    .then(b.total_value.cmp(&a.total_value))
            });
        }
        let hotspots: Vec<Value> = items
            .into_iter()
            .take(limit)
            .enumerate()
            .map(|(idx, f)| {
                json!({
                    "rank": idx + 1,
                    "function": if f.function_name.is_empty() { "(anonymous)" } else { f.function_name.as_str() },
                    "file": f.file_name,
                    "line": f.line_number,
                    "code": origin_str(f.origin),
                    "selfValue": f.self_value,
                    "totalValue": f.total_value,
                    "ownValue": f.own_value,
                    "selfSharePct": pct(f.self_value, window_total),
                    "totalSharePct": pct(f.total_value, window_total),
                    "ownCodeSharePct": pct(f.own_value, window_total),
                })
            })
            .collect();
        let n = hotspots.len();
        Ok(json_outcome(
            json!({
                "tool": "get_profile_hotspots",
                "windowTotal": window_total,
                "onlyOwnCode": only_own_code,
                "hotspots": hotspots,
                "profiles": hotspots,
                "count": n,
            }),
            n,
        ))
    }

    async fn tool_compare_profiles(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let (before_start, before_end, after_start, after_end) = parse_comparison_windows(args)?;
        let limit = arg_limit(args, 8, 20) as usize;
        let service_id = arg_str(args, "serviceId");
        let profile_type = arg_str(args, "profileType");

        let before_rows = self
            .fetch_profile_sample_groups(
                &before_start.to_rfc3339(),
                &before_end.to_rfc3339(),
                service_id,
                profile_type,
            )
            .await?;
        let after_rows = self
            .fetch_profile_sample_groups(
                &after_start.to_rfc3339(),
                &after_end.to_rfc3339(),
                service_id,
                profile_type,
            )
            .await?;
        let (before_total, before_map) = aggregate_profile_samples(&before_rows);
        let (after_total, after_map) = aggregate_profile_samples(&after_rows);

        let all_keys: HashSet<(String, String)> =
            before_map.keys().chain(after_map.keys()).cloned().collect();

        let mut changes = Vec::new();
        for key in all_keys {
            let b = before_map.get(&key);
            let a = after_map.get(&key);
            let self_before = b.map_or(0.0, |f| pct(f.self_value, before_total));
            let self_after = a.map_or(0.0, |f| pct(f.self_value, after_total));
            let total_before = b.map_or(0.0, |f| pct(f.total_value, before_total));
            let total_after = a.map_or(0.0, |f| pct(f.total_value, after_total));
            let own_before = b.map_or(0.0, |f| pct(f.own_value, before_total));
            let own_after = a.map_or(0.0, |f| pct(f.own_value, after_total));
            let self_delta = ((self_after - self_before) * 100.0).round() / 100.0;
            let own_delta = ((own_after - own_before) * 100.0).round() / 100.0;
            let origin = a.or(b).map_or(FrameOrigin::Own, |f| f.origin);
            let status = if b.is_none() {
                "new"
            } else if a.is_none() {
                "gone"
            } else if self_delta > 0.0 {
                "slower"
            } else {
                "faster"
            };
            changes.push((
                self_delta,
                own_delta,
                origin,
                json!({
                    "function": if key.0.is_empty() { "(anonymous)" } else { key.0.as_str() },
                    "file": key.1,
                    "code": origin_str(origin),
                    "selfBeforePct": self_before,
                    "selfAfterPct": self_after,
                    "selfDeltaPoints": self_delta,
                    "totalBeforePct": total_before,
                    "totalAfterPct": total_after,
                    "ownCodeBeforePct": own_before,
                    "ownCodeAfterPct": own_after,
                    "ownCodeDeltaPoints": own_delta,
                    "status": status,
                }),
            ));
        }

        let mut slower_items: Vec<(f64, Value)> = changes
            .iter()
            .filter(|(d, _, _, _)| *d > 0.0)
            .map(|(d, _, _, v)| (*d, v.clone()))
            .collect();
        slower_items.sort_by(|a, b| b.0.total_cmp(&a.0));
        let slower: Vec<Value> = slower_items
            .into_iter()
            .take(limit)
            .map(|(_, v)| v)
            .collect();

        let mut faster_items: Vec<(f64, Value)> = changes
            .iter()
            .filter(|(d, _, _, _)| *d < 0.0)
            .map(|(d, _, _, v)| (*d, v.clone()))
            .collect();
        faster_items.sort_by(|a, b| a.0.total_cmp(&b.0));
        let faster: Vec<Value> = faster_items
            .into_iter()
            .take(limit)
            .map(|(_, v)| v)
            .collect();

        let mut own_items: Vec<(f64, Value)> = changes
            .iter()
            .filter(|(_, od, origin, _)| *origin == FrameOrigin::Own && *od > 0.0)
            .map(|(_, od, _, v)| (*od, v.clone()))
            .collect();
        own_items.sort_by(|a, b| b.0.total_cmp(&a.0));
        let own_growth: Vec<Value> = own_items.into_iter().take(limit).map(|(_, v)| v).collect();

        let n = slower.len() + faster.len();
        Ok(json_outcome(
            json!({
                "tool": "compare_profiles",
                "beforeWindow": { "start": before_start.to_rfc3339(), "end": before_end.to_rfc3339(), "totalValue": before_total },
                "afterWindow": { "start": after_start.to_rfc3339(), "end": after_end.to_rfc3339(), "totalValue": after_total },
                "slower": slower,
                "faster": faster,
                "ownCodeGrowth": own_growth,
                "count": n,
            }),
            n,
        ))
    }

    async fn tool_profile_function(&self, args: &Value) -> Result<ToolExecutionOutcome, String> {
        let Some(function_name) = arg_str(args, "functionName") else {
            return Err("functionName is required.".to_string());
        };
        let file_filter = arg_str(args, "fileName");
        let service_id = arg_str(args, "serviceId");
        let profile_type = arg_str(args, "profileType");
        let (start, end) = ch_time_window(args, 60);

        let sample_rows = self
            .fetch_profile_sample_groups(&start, &end, service_id, profile_type)
            .await?;
        let (window_total, _) = aggregate_profile_samples(&sample_rows);

        let mut self_val: u64 = 0;
        let mut total_val: u64 = 0;
        let mut own_val: u64 = 0;
        let mut line_counts: HashMap<i64, u64> = HashMap::new();
        let mut callers: HashMap<String, u64> = HashMap::new();
        let mut callees: HashMap<String, u64> = HashMap::new();
        let mut matched_file = file_filter.unwrap_or("").to_string();

        for row in &sample_rows {
            let value = json_u64(row.get("sampleValue").or_else(|| row.get("value")));
            if value == 0 {
                continue;
            }
            let Some(stack_arr) = row.get("stacktrace").and_then(Value::as_array) else {
                continue;
            };
            let types_arr = row.get("frameTypes").and_then(Value::as_array);
            let frames: Vec<ParsedFrame> = stack_arr
                .iter()
                .enumerate()
                .filter_map(|(idx, f)| {
                    let raw = f.as_str()?;
                    let ftype = types_arr
                        .and_then(|arr| arr.get(idx))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    Some(parse_profile_frame(raw, ftype))
                })
                .collect();
            let matching_indices: Vec<usize> = frames
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    f.function_name == function_name
                        && file_filter.is_none_or(|ff| f.file_name == ff)
                })
                .map(|(idx, _)| idx)
                .collect();
            if matching_indices.is_empty() {
                continue;
            }
            total_val = total_val.saturating_add(value);
            if matched_file.is_empty() {
                matched_file = frames[matching_indices[0]].file_name.clone();
            }
            if matching_indices.contains(&0) {
                self_val = self_val.saturating_add(value);
            }
            if let Some(first_own_idx) = frames.iter().position(|f| f.origin == FrameOrigin::Own) {
                if matching_indices.contains(&first_own_idx) {
                    own_val = own_val.saturating_add(value);
                }
            }
            for &idx in &matching_indices {
                let ln = frames[idx].line_number;
                if ln > 0 {
                    *line_counts.entry(ln).or_default() += value;
                }
                if let Some(caller) = frames.get(idx + 1) {
                    *callers.entry(caller.function_name.clone()).or_default() += value;
                }
                if idx > 0 {
                    if let Some(callee) = frames.get(idx - 1) {
                        *callees.entry(callee.function_name.clone()).or_default() += value;
                    }
                }
            }
        }

        if total_val == 0 {
            return Ok(json_outcome(
                json!({
                    "tool": "get_profile_function",
                    "functionName": function_name,
                    "found": false,
                    "count": 0,
                }),
                0,
            ));
        }

        let hottest_line = line_counts
            .into_iter()
            .max_by_key(|(_, v)| *v)
            .map(|(ln, _)| ln);
        let mut caller_list: Vec<(String, u64)> = callers.into_iter().collect();
        caller_list.sort_by_key(|a| Reverse(a.1));
        let mut callee_list: Vec<(String, u64)> = callees.into_iter().collect();
        callee_list.sort_by_key(|a| Reverse(a.1));

        let before_comparison = if let (Some(b_start), Some(b_end)) = (
            arg_str(args, "beforeStartTime"),
            arg_str(args, "beforeEndTime"),
        ) {
            let b_rows = self
                .fetch_profile_sample_groups(b_start, b_end, service_id, profile_type)
                .await?;
            let (b_total, b_map) = aggregate_profile_samples(&b_rows);
            let b_match = b_map.values().find(|f| {
                f.function_name == function_name && file_filter.is_none_or(|ff| f.file_name == ff)
            });
            Some(json!({
                "beforeSelfSharePct": b_match.map_or(0.0, |f| pct(f.self_value, b_total)),
                "beforeTotalSharePct": b_match.map_or(0.0, |f| pct(f.total_value, b_total)),
                "beforeWindowTotal": b_total,
            }))
        } else {
            None
        };

        Ok(json_outcome(
            json!({
                "tool": "get_profile_function",
                "found": true,
                "functionName": function_name,
                "fileName": matched_file,
                "hottestLine": hottest_line,
                "windowTotal": window_total,
                "selfValue": self_val,
                "totalValue": total_val,
                "ownValue": own_val,
                "selfSharePct": pct(self_val, window_total),
                "totalSharePct": pct(total_val, window_total),
                "ownCodeSharePct": pct(own_val, window_total),
                "callers": caller_list.into_iter().take(10).map(|(name, v)| json!({ "function": name, "value": v, "sharePct": pct(v, window_total) })).collect::<Vec<_>>(),
                "callees": callee_list.into_iter().take(10).map(|(name, v)| json!({ "function": name, "value": v, "sharePct": pct(v, window_total) })).collect::<Vec<_>>(),
                "beforeComparison": before_comparison,
                "count": 1,
            }),
            1,
        ))
    }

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
