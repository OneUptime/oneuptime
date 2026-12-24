//! Node/MCP-parity ClickHouse telemetry tools on [`PgClickHouseToolExecutor`] (`#16581`):
//! `query_metrics` (time buckets, P50/P75/P90/P95/P99, `attributes`, `groupBy`, host
//! auto-splitting, OTLP `Histogram` & `ExponentialHistogram`), `search_logs` (`attributes`),
//! `log_histogram` (`severityTexts` + adaptive bucket sizing), and `query_traces`
//! (`groupBy`, `metric`, `rootOnly`).

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

use super::*;
use crate::agentic::ToolExecutionOutcome;

const MAX_ATTRIBUTE_FILTERS: usize = 10;
const MAX_GROUP_BY_KEYS: usize = 3;
const MAX_ATTRIBUTE_KEY_LENGTH: usize = 256;
const MAX_ATTRIBUTE_VALUE_LENGTH: usize = 1024;
const MAX_GROUPED_SERIES: usize = 10;
const MAX_HISTOGRAM_BUCKETS: f64 = 48.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetricAgg {
    Avg,
    Max,
    Min,
    Sum,
    Count,
    P50,
    P75,
    P90,
    P95,
    P99,
}

impl MetricAgg {
    fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.unwrap_or("Avg").trim().to_ascii_lowercase().as_str() {
            "avg" => Ok(Self::Avg),
            "max" => Ok(Self::Max),
            "min" => Ok(Self::Min),
            "sum" => Ok(Self::Sum),
            "count" => Ok(Self::Count),
            "p50" => Ok(Self::P50),
            "p75" => Ok(Self::P75),
            "p90" => Ok(Self::P90),
            "p95" => Ok(Self::P95),
            "p99" => Ok(Self::P99),
            other => Err(format!("Invalid aggregationType: {other}")),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Avg => "Avg",
            Self::Max => "Max",
            Self::Min => "Min",
            Self::Sum => "Sum",
            Self::Count => "Count",
            Self::P50 => "P50",
            Self::P75 => "P75",
            Self::P90 => "P90",
            Self::P95 => "P95",
            Self::P99 => "P99",
        }
    }

    fn quantile(self) -> Option<f64> {
        match self {
            Self::P50 => Some(0.50),
            Self::P75 => Some(0.75),
            Self::P90 => Some(0.90),
            Self::P95 => Some(0.95),
            Self::P99 => Some(0.99),
            _ => None,
        }
    }

    fn scalar_sql(self) -> &'static str {
        match self {
            Self::Avg => "avg(value)",
            Self::Max => "max(value)",
            Self::Min => "min(value)",
            Self::Sum => "sum(value)",
            Self::Count => "count()",
            Self::P50 => "quantile(0.50)(value)",
            Self::P75 => "quantile(0.75)(value)",
            Self::P90 => "quantile(0.90)(value)",
            Self::P95 => "quantile(0.95)(value)",
            Self::P99 => "quantile(0.99)(value)",
        }
    }
}

/// Host metrics reported once per attribute value that become meaningless if averaged together
/// (`AttributeSplitMetrics.ts` / `ou-mcp/src/toolbox/attributes.rs`).
struct HostSplitSpec {
    metric: &'static str,
    keys: &'static [&'static str],
    note: &'static str,
}

const HOST_SPLIT_SPECS: &[HostSplitSpec] = &[
    HostSplitSpec {
        metric: "system.cpu.utilization",
        keys: &["state", "cpu.mode"],
        note: "Auto-split by CPU state (user, system, idle, wait). Busy CPU is user + system.",
    },
    HostSplitSpec {
        metric: "system.cpu.time",
        keys: &["state", "cpu.mode"],
        note: "Auto-split by CPU state (user, system, idle, wait).",
    },
    HostSplitSpec {
        metric: "system.memory.utilization",
        keys: &["state", "system.memory.state"],
        note: "Auto-split by memory state (used, free, cached, buffered).",
    },
    HostSplitSpec {
        metric: "system.memory.usage",
        keys: &["state", "system.memory.state"],
        note: "Auto-split by memory state (used, free, cached, buffered).",
    },
    HostSplitSpec {
        metric: "system.filesystem.utilization",
        keys: &["mountpoint", "system.filesystem.mountpoint"],
        note: "Auto-split by filesystem mountpoint so a full disk is not hidden by averaging.",
    },
    HostSplitSpec {
        metric: "system.filesystem.usage",
        keys: &["mountpoint", "system.filesystem.mountpoint"],
        note: "Auto-split by filesystem mountpoint.",
    },
    HostSplitSpec {
        metric: "system.network.io",
        keys: &["device", "direction"],
        note: "Auto-split by network device and direction.",
    },
    HostSplitSpec {
        metric: "system.disk.io",
        keys: &["device", "direction"],
        note: "Auto-split by disk device and direction.",
    },
];

pub(super) fn parse_attribute_filters(args: &Value) -> Result<Vec<(String, String)>, String> {
    let Some(raw) = args.get("attributes") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(obj) = raw.as_object() else {
        return Err(
            "attributes must be an object of attribute keys and values, e.g. {\"state\": \"idle\"}."
                .to_string(),
        );
    };
    let mut out = Vec::new();
    for (k, v) in obj {
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        if key.len() > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(format!(
                "Attribute key is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters."
            ));
        }
        let val = match v {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => {
                return Err(format!(
                    "The value of attribute \"{key}\" must be a string, number, or boolean."
                ));
            }
        };
        if val.len() > MAX_ATTRIBUTE_VALUE_LENGTH {
            return Err(format!(
                "The value of attribute \"{key}\" is longer than {MAX_ATTRIBUTE_VALUE_LENGTH} characters."
            ));
        }
        out.push((key.to_string(), val));
    }
    if out.len() > MAX_ATTRIBUTE_FILTERS {
        return Err(format!(
            "At most {MAX_ATTRIBUTE_FILTERS} attribute filters are supported; {} were given.",
            out.len()
        ));
    }
    Ok(out)
}

fn parse_group_by(args: &Value) -> Result<Vec<String>, String> {
    let items: Vec<&Value> = match args.get("groupBy") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(s)) if s.trim().is_empty() => return Ok(Vec::new()),
        Some(Value::Array(arr)) => arr.iter().collect(),
        Some(single) => vec![single],
    };
    let mut keys = Vec::new();
    for item in items {
        let Some(k) = item.as_str().map(str::trim) else {
            return Err("groupBy must be a list of attribute keys, e.g. [\"state\"].".to_string());
        };
        if k.is_empty() || keys.iter().any(|existing| existing == k) {
            continue;
        }
        if k.len() > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(format!(
                "groupBy key is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters."
            ));
        }
        keys.push(k.to_string());
    }
    if keys.len() > MAX_GROUP_BY_KEYS {
        return Err(format!(
            "groupBy takes at most {MAX_GROUP_BY_KEYS} attribute keys; {} were given.",
            keys.len()
        ));
    }
    Ok(keys)
}

fn choose_bucket_minutes(
    start_iso: &str,
    end_iso: &str,
    requested: Option<i64>,
    grouped: bool,
) -> i64 {
    if let Some(m) = requested.filter(|&m| m >= 1) {
        return m.clamp(1, 1440);
    }
    let span_mins = match (
        DateTime::parse_from_rfc3339(start_iso),
        DateTime::parse_from_rfc3339(end_iso),
    ) {
        (Ok(s), Ok(e)) => (e.with_timezone(&Utc) - s.with_timezone(&Utc))
            .num_minutes()
            .max(1),
        _ => 60,
    };
    if grouped {
        for cand in [1_i64, 5, 15, 30, 60] {
            if (span_mins / cand) < 49 {
                return cand;
            }
        }
        return 1440;
    }
    let hours = span_mins as f64 / 60.0;
    if hours <= 3.0 {
        1
    } else if hours <= 12.0 {
        5
    } else if hours <= 24.0 {
        15
    } else if hours <= 72.0 {
        30
    } else if hours <= 168.0 {
        60
    } else {
        1440
    }
}

fn attr_sql_expr(key: &str) -> String {
    format!("attributes['{}']", ch_escape(key))
}

fn coalesced_attr_expr(keys: &[&str]) -> String {
    if keys.len() == 1 {
        return attr_sql_expr(keys[0]);
    }
    let mut parts: Vec<String> = keys
        .iter()
        .take(keys.len().saturating_sub(1))
        .map(|k| format!("nullIf({}, '')", attr_sql_expr(k)))
        .collect();
    if let Some(last) = keys.last() {
        parts.push(attr_sql_expr(last));
    }
    format!("coalesce({})", parts.join(", "))
}

fn json_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_i64().map(|i| i as f64))
            .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
    })
    .filter(|n| n.is_finite())
}

fn json_u64_vec(val: Option<&Value>) -> Vec<u64> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| {
                    v.as_u64()
                        .or_else(|| v.as_i64().map(|i| i.max(0) as u64))
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                        .unwrap_or(0)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn json_f64_vec(val: Option<&Value>) -> Vec<f64> {
    val.and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| json_f64(Some(v))).collect())
        .unwrap_or_default()
}

/// Estimates a quantile `q` in `[0.0, 1.0]` from OTLP explicit histogram bucket counts & bounds.
fn estimate_explicit_histogram_quantile(
    q: f64,
    counts: &[u64],
    bounds: &[f64],
    min_val: Option<f64>,
    max_val: Option<f64>,
) -> Option<f64> {
    let total: u64 = counts.iter().copied().sum();
    if total == 0 {
        return None;
    }
    let target = q.clamp(0.0, 1.0) * (total as f64);
    let mut cumulative: u64 = 0;
    for (idx, &c) in counts.iter().enumerate() {
        if c == 0 {
            continue;
        }
        let prev = cumulative as f64;
        cumulative = cumulative.saturating_add(c);
        if (cumulative as f64) >= target {
            let lower = if idx == 0 {
                min_val.unwrap_or_else(|| bounds.first().copied().unwrap_or(0.0).min(0.0))
            } else {
                bounds.get(idx - 1).copied().unwrap_or(0.0)
            };
            let upper = bounds.get(idx).copied().or(max_val).unwrap_or(lower);
            let frac = ((target - prev) / (c as f64)).clamp(0.0, 1.0);
            return Some(lower + frac * (upper - lower));
        }
    }
    max_val.or_else(|| bounds.last().copied())
}

/// Estimates a quantile `q` in `[0.0, 1.0]` from an OTLP ExponentialHistogram row.
fn estimate_exp_histogram_quantile(
    q: f64,
    scale: i32,
    zero_count: u64,
    pos_offset: i32,
    pos_counts: &[u64],
    neg_offset: i32,
    neg_counts: &[u64],
) -> Option<f64> {
    let base = 2.0_f64.powf(2.0_f64.powi(-scale));
    let mut intervals: Vec<(f64, f64, u64)> = Vec::new();
    // Negative buckets from most negative to closest to 0
    for (i, &c) in neg_counts.iter().enumerate().rev() {
        if c == 0 {
            continue;
        }
        let idx = neg_offset + i as i32;
        let lo = -base.powi(idx + 1);
        let hi = -base.powi(idx);
        intervals.push((lo, hi, c));
    }
    if zero_count > 0 {
        intervals.push((0.0, 0.0, zero_count));
    }
    for (i, &c) in pos_counts.iter().enumerate() {
        if c == 0 {
            continue;
        }
        let idx = pos_offset + i as i32;
        let lo = base.powi(idx);
        let hi = base.powi(idx + 1);
        intervals.push((lo, hi, c));
    }
    let total: u64 = intervals.iter().map(|(_, _, c)| *c).sum();
    if total == 0 {
        return None;
    }
    let target = q.clamp(0.0, 1.0) * (total as f64);
    let mut cumulative: u64 = 0;
    for (lo, hi, c) in intervals {
        let prev = cumulative as f64;
        cumulative = cumulative.saturating_add(c);
        if (cumulative as f64) >= target {
            let frac = ((target - prev) / (c as f64)).clamp(0.0, 1.0);
            return Some(lo + frac * (hi - lo));
        }
    }
    None
}

#[derive(Default)]
struct HistogramBucketAccum {
    sum: f64,
    count: u64,
    min: Option<f64>,
    max: Option<f64>,
    explicit_bounds: Vec<f64>,
    explicit_counts: Vec<u64>,
    exp_scale: Option<i32>,
    exp_zero_count: u64,
    exp_pos_offset: i32,
    exp_pos_counts: Vec<u64>,
    exp_neg_offset: i32,
    exp_neg_counts: Vec<u64>,
}

impl HistogramBucketAccum {
    fn absorb(&mut self, row: &Value) {
        let row_count = row
            .get("count")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_i64().map(|i| i.max(0) as u64))
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            })
            .unwrap_or(0);
        let row_sum = json_f64(row.get("sum")).unwrap_or(0.0);
        self.count = self.count.saturating_add(row_count);
        self.sum += row_sum;
        if let Some(m) = json_f64(row.get("min")) {
            self.min = Some(self.min.map_or(m, |cur| cur.min(m)));
        }
        if let Some(m) = json_f64(row.get("max")) {
            self.max = Some(self.max.map_or(m, |cur| cur.max(m)));
        }

        let pt = row
            .get("metricPointType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if pt == "ExponentialHistogram" {
            let scale = row.get("scale").and_then(Value::as_i64).unwrap_or(0) as i32;
            let zc = row
                .get("zeroCount")
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
                .unwrap_or(0);
            let po = row
                .get("positiveOffset")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            let pc = json_u64_vec(row.get("positiveBucketCounts"));
            let no = row
                .get("negativeOffset")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            let nc = json_u64_vec(row.get("negativeBucketCounts"));
            if self.exp_scale.is_none() {
                self.exp_scale = Some(scale);
                self.exp_pos_offset = po;
                self.exp_pos_counts = pc;
                self.exp_neg_offset = no;
                self.exp_neg_counts = nc;
            } else if self.exp_scale == Some(scale) {
                if po == self.exp_pos_offset {
                    if self.exp_pos_counts.len() < pc.len() {
                        self.exp_pos_counts.resize(pc.len(), 0);
                    }
                    for (dst, src) in self.exp_pos_counts.iter_mut().zip(pc) {
                        *dst = dst.saturating_add(src);
                    }
                }
                if no == self.exp_neg_offset {
                    if self.exp_neg_counts.len() < nc.len() {
                        self.exp_neg_counts.resize(nc.len(), 0);
                    }
                    for (dst, src) in self.exp_neg_counts.iter_mut().zip(nc) {
                        *dst = dst.saturating_add(src);
                    }
                }
            }
            self.exp_zero_count = self.exp_zero_count.saturating_add(zc);
        } else {
            let bounds = json_f64_vec(row.get("explicitBounds"));
            let counts = json_u64_vec(row.get("bucketCounts"));
            if self.explicit_counts.is_empty() && !counts.is_empty() {
                self.explicit_bounds = bounds;
                self.explicit_counts = counts;
            } else if self.explicit_bounds == bounds && self.explicit_counts.len() == counts.len() {
                for (dst, src) in self.explicit_counts.iter_mut().zip(counts) {
                    *dst = dst.saturating_add(src);
                }
            }
        }
    }

    fn compute(&self, agg: MetricAgg) -> Option<f64> {
        match agg {
            MetricAgg::Avg => (self.count > 0).then_some(self.sum / (self.count as f64)),
            MetricAgg::Sum => Some(self.sum),
            MetricAgg::Count => Some(self.count as f64),
            MetricAgg::Min => self.min,
            MetricAgg::Max => self.max,
            q_agg => {
                let q = q_agg.quantile()?;
                if let Some(scale) = self.exp_scale {
                    estimate_exp_histogram_quantile(
                        q,
                        scale,
                        self.exp_zero_count,
                        self.exp_pos_offset,
                        &self.exp_pos_counts,
                        self.exp_neg_offset,
                        &self.exp_neg_counts,
                    )
                } else {
                    estimate_explicit_histogram_quantile(
                        q,
                        &self.explicit_counts,
                        &self.explicit_bounds,
                        self.min,
                        self.max,
                    )
                }
            }
        }
    }
}

fn build_series_summary(rows: &[Value], group_keys: &[String]) -> Vec<Value> {
    let mut by_series: HashMap<String, Vec<(String, f64)>> = HashMap::new();
    for row in rows {
        let Some(val) = json_f64(row.get("value")) else {
            continue;
        };
        let bucket = row
            .get("bucket")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let label = group_keys
            .iter()
            .enumerate()
            .map(|(idx, k)| {
                let col = format!("g{idx}");
                let v = row.get(&col).and_then(Value::as_str).unwrap_or("");
                format!("{k}={}", if v.is_empty() { "(empty)" } else { v })
            })
            .collect::<Vec<_>>()
            .join(", ");
        by_series.entry(label).or_default().push((bucket, val));
    }

    let mut ranked: Vec<(f64, Value)> = by_series
        .into_iter()
        .map(|(label, mut pts)| {
            pts.sort_by(|a, b| a.0.cmp(&b.0));
            let min_v = pts.iter().map(|(_, v)| *v).reduce(f64::min).unwrap_or(0.0);
            let max_v = pts.iter().map(|(_, v)| *v).reduce(f64::max).unwrap_or(0.0);
            let avg_v = pts.iter().map(|(_, v)| *v).sum::<f64>() / (pts.len().max(1) as f64);
            let latest_v = pts.last().map(|(_, v)| *v).unwrap_or(0.0);
            let points: Vec<Value> = pts
                .iter()
                .map(|(b, v)| json!({ "bucket": b, "value": (*v * 10000.0).round() / 10000.0 }))
                .collect();
            (
                max_v,
                json!({
                    "series": label,
                    "min": (min_v * 10000.0).round() / 10000.0,
                    "avg": (avg_v * 10000.0).round() / 10000.0,
                    "max": (max_v * 10000.0).round() / 10000.0,
                    "latest": (latest_v * 10000.0).round() / 10000.0,
                    "points": points,
                }),
            )
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked
        .into_iter()
        .take(MAX_GROUPED_SERIES)
        .map(|(_, v)| v)
        .collect()
}

impl PgClickHouseToolExecutor {
    /// `search_logs`: supports `startTime`/`endTime`, `bodySearchText`/`query`, `traceId`,
    /// `serviceId`, `severityTexts`, and `attributes` equality filters (`#16581`).
    pub(super) async fn tool_ch_search_logs_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 50, 200);
        let (start, end) = ch_time_window(args, 60);
        let attr_filters = parse_attribute_filters(args)?;
        let mut conds = vec![
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(body) = arg_str(args, "bodySearchText").or_else(|| arg_str(args, "query")) {
            conds.push(format!(
                "positionCaseInsensitive(body, '{}') > 0",
                ch_escape(body)
            ));
        }
        if let Some(trace_id) = arg_str(args, "traceId") {
            conds.push(format!("traceId = '{}'", ch_escape(trace_id)));
        }
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(sevs) = args.get("severityTexts").and_then(Value::as_array) {
            let quoted: Vec<String> = sevs
                .iter()
                .filter_map(Value::as_str)
                .map(|s| format!("'{}'", ch_escape(s)))
                .collect();
            if !quoted.is_empty() {
                conds.push(format!("severityText IN ({})", quoted.join(",")));
            }
        }
        for (k, v) in &attr_filters {
            conds.push(format!(
                "attributes['{}'] = '{}'",
                ch_escape(k),
                ch_escape(v)
            ));
        }
        let query = ChSelectQuery::new(
            "time, primaryEntityId AS serviceId, severityText, traceId, spanId, body",
            "LogItemV3",
            conds,
            format!("ORDER BY time DESC LIMIT {limit}"),
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "logs": rows, "count": n }), n))
    }

    /// `log_histogram`: honors `severityTexts`, `bodySearchText`, `serviceId`, and adaptive
    /// bucket sizing (`<= 48` buckets) (`#16581`).
    pub(super) async fn tool_ch_log_histogram_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (start, end) = ch_time_window(args, 60);
        let span_mins = match (
            DateTime::parse_from_rfc3339(&start),
            DateTime::parse_from_rfc3339(&end),
        ) {
            (Ok(s), Ok(e)) => (e.with_timezone(&Utc) - s.with_timezone(&Utc))
                .num_minutes()
                .max(1) as f64,
            _ => 60.0,
        };
        let bucket_mins = (span_mins / MAX_HISTOGRAM_BUCKETS).ceil().max(1.0) as i64;
        let mut conds = vec![
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(body) = arg_str(args, "bodySearchText") {
            conds.push(format!(
                "positionCaseInsensitive(body, '{}') > 0",
                ch_escape(body)
            ));
        }
        if let Some(sevs) = args.get("severityTexts").and_then(Value::as_array) {
            let quoted: Vec<String> = sevs
                .iter()
                .filter_map(Value::as_str)
                .map(|s| format!("'{}'", ch_escape(s)))
                .collect();
            if !quoted.is_empty() {
                conds.push(format!("severityText IN ({})", quoted.join(",")));
            }
        }
        let query = ChSelectQuery::new(
            format!("toStartOfInterval(time, INTERVAL {bucket_mins} MINUTE) AS bucket, severityText, count() AS count"),
            "LogItemV3",
            conds,
            "GROUP BY bucket, severityText ORDER BY bucket ASC LIMIT 200",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "buckets": rows, "bucketMinutes": bucket_mins, "count": n }),
            n,
        ))
    }

    /// `query_metrics`: full Node/MCP parity with time buckets, `Avg`/`Max`/`Min`/`Sum`/`Count`/
    /// `P50`/`P75`/`P90`/`P95`/`P99`, `attributes` filters, `groupBy`, host auto-splitting, and
    /// OTLP `Histogram`/`ExponentialHistogram` aggregation (`#16581`).
    pub(super) async fn tool_ch_query_metrics_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let agg = MetricAgg::parse(arg_str(args, "aggregationType"))?;
        let attr_filters = parse_attribute_filters(args)?;
        let mut group_keys = parse_group_by(args)?;
        let metric_name = arg_str(args, "metricName").or_else(|| arg_str(args, "query"));

        // Host auto-splitting when caller neither grouped nor pinned the split attribute.
        let mut split_note: Option<&'static str> = None;
        let mut auto_split_expr: Option<(String, String)> = None;
        if group_keys.is_empty() {
            if let Some(m) = metric_name {
                if let Some(spec) = HOST_SPLIT_SPECS
                    .iter()
                    .find(|s| s.metric.eq_ignore_ascii_case(m))
                {
                    let already_pinned = attr_filters
                        .iter()
                        .any(|(k, _)| spec.keys.iter().any(|sk| k.eq_ignore_ascii_case(sk)));
                    if !already_pinned {
                        group_keys.push(spec.keys[0].to_string());
                        auto_split_expr =
                            Some((spec.keys[0].to_string(), coalesced_attr_expr(spec.keys)));
                        split_note = Some(spec.note);
                    }
                }
            }
        }

        let (start, end) = ch_time_window(args, 60);
        let bucket_mins = choose_bucket_minutes(
            &start,
            &end,
            args.get("bucketMinutes").and_then(Value::as_i64),
            !group_keys.is_empty(),
        );

        let mut conds = vec![
            format!("time >= parseDateTime64BestEffort('{start}')"),
            format!("time <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(name) = metric_name {
            conds.push(format!("name = '{}'", ch_escape(name)));
        }
        if let Some(svc) = arg_uuid(args, "serviceId").or_else(|| arg_uuid(args, "entityId")) {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        for (k, v) in &attr_filters {
            conds.push(format!(
                "attributes['{}'] = '{}'",
                ch_escape(k),
                ch_escape(v)
            ));
        }

        let group_exprs: Vec<String> = group_keys
            .iter()
            .enumerate()
            .map(|(idx, key)| {
                if idx == 0 {
                    if let Some((_, ref expr)) = auto_split_expr {
                        return expr.clone();
                    }
                }
                attr_sql_expr(key)
            })
            .collect();

        // Check whether this slice contains OTLP Histogram / ExponentialHistogram rows.
        let mut hist_conds = conds.clone();
        hist_conds.push("metricPointType IN ('Histogram', 'ExponentialHistogram')".to_string());
        let probe_query = ChSelectQuery::new(
            "count() AS histCount",
            "MetricItemV3",
            hist_conds,
            "LIMIT 1",
        );
        let has_histograms = self
            .run_ch_select(&probe_query)
            .await?
            .first()
            .and_then(|r| json_f64(r.get("histCount")))
            .is_some_and(|c| c > 0.0);

        let rows: Vec<Value> = if has_histograms {
            self.query_histogram_metrics(&conds, &group_exprs, &group_keys, bucket_mins, agg)
                .await?
        } else {
            let mut select_parts = vec![
                "name".to_string(),
                format!("toStartOfInterval(time, INTERVAL {bucket_mins} MINUTE) AS bucket"),
            ];
            let mut group_by_parts = vec!["name".to_string(), "bucket".to_string()];
            for (idx, expr) in group_exprs.iter().enumerate() {
                let alias = format!("g{idx}");
                select_parts.push(format!("{expr} AS {alias}"));
                group_by_parts.push(alias);
            }
            select_parts.push(format!("{} AS value", agg.scalar_sql()));
            select_parts.push("count() AS sampleCount".to_string());

            let query = ChSelectQuery::new(
                select_parts.join(", "),
                "MetricItemV3",
                conds,
                format!(
                    "GROUP BY {} ORDER BY bucket ASC LIMIT 500",
                    group_by_parts.join(", ")
                ),
            );
            let mut raw = self.run_ch_select(&query).await?;
            for row in &mut raw {
                if let Some(obj) = row.as_object_mut() {
                    for (idx, key) in group_keys.iter().enumerate() {
                        if let Some(val) = obj.get(&format!("g{idx}")).cloned() {
                            obj.insert(key.clone(), val);
                        }
                    }
                }
            }
            raw
        };

        let n = rows.len();
        let mut payload = json!({
            "metrics": rows,
            "aggregationType": agg.as_str(),
            "bucketMinutes": bucket_mins,
            "isHistogram": has_histograms,
            "count": n,
        });
        if !group_keys.is_empty() {
            let series = build_series_summary(
                payload["metrics"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
                &group_keys,
            );
            payload["groupBy"] = json!(group_keys);
            payload["series"] = Value::Array(series);
        }
        if let Some(note) = split_note {
            payload["note"] = json!(note);
        }
        Ok(json_outcome(payload, n))
    }

    async fn query_histogram_metrics(
        &self,
        conds: &[String],
        group_exprs: &[String],
        group_keys: &[String],
        bucket_mins: i64,
        agg: MetricAgg,
    ) -> Result<Vec<Value>, String> {
        let mut select_parts = vec![
            "name".to_string(),
            "metricPointType".to_string(),
            format!("toStartOfInterval(time, INTERVAL {bucket_mins} MINUTE) AS bucket"),
            "count".to_string(),
            "sum".to_string(),
            "min".to_string(),
            "max".to_string(),
            "bucketCounts".to_string(),
            "explicitBounds".to_string(),
            "scale".to_string(),
            "zeroCount".to_string(),
            "positiveOffset".to_string(),
            "positiveBucketCounts".to_string(),
            "negativeOffset".to_string(),
            "negativeBucketCounts".to_string(),
        ];
        for (idx, expr) in group_exprs.iter().enumerate() {
            select_parts.push(format!("{expr} AS g{idx}"));
        }
        let query = ChSelectQuery::new(
            select_parts.join(", "),
            "MetricItemV3",
            conds.to_vec(),
            "ORDER BY time ASC LIMIT 2000",
        );
        let raw_rows = self.run_ch_select(&query).await?;

        let mut grouped: BTreeMap<(String, String, Vec<String>), HistogramBucketAccum> =
            BTreeMap::new();
        for row in &raw_rows {
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let bucket = row
                .get("bucket")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let gvals: Vec<String> = (0..group_keys.len())
                .map(|idx| {
                    row.get(format!("g{idx}"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                })
                .collect();
            grouped
                .entry((bucket, name, gvals))
                .or_default()
                .absorb(row);
        }

        let mut out = Vec::with_capacity(grouped.len());
        for ((bucket, name, gvals), acc) in grouped {
            let Some(val) = acc.compute(agg) else {
                continue;
            };
            let mut obj = Map::new();
            obj.insert("name".to_string(), json!(name));
            obj.insert("bucket".to_string(), json!(bucket));
            obj.insert(
                "value".to_string(),
                json!((val * 10000.0).round() / 10000.0),
            );
            obj.insert("sampleCount".to_string(), json!(acc.count));
            for (idx, (key, gval)) in group_keys.iter().zip(&gvals).enumerate() {
                obj.insert(format!("g{idx}"), json!(gval));
                obj.insert(key.clone(), json!(gval));
            }
            out.push(Value::Object(obj));
        }
        Ok(out)
    }

    /// `query_traces`: honors `groupBy` (`name`/`primaryEntityId`/`kind`/`statusCode`/
    /// `isRootSpan`), `metric` (`count`/`errorCount`/`avgDuration`/`minDuration`/`maxDuration`/
    /// `p50Duration`/`p90Duration`/`p95Duration`/`p99Duration`), `rootOnly`, `hasException`,
    /// `serviceId`, and `nameSearchText` (`#16581`).
    pub(super) async fn tool_ch_query_traces_full(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let (start, end) = ch_time_window(args, 60);
        let group_by = arg_str(args, "groupBy").unwrap_or("name");
        let (group_col, group_alias) = match group_by {
            "name" => ("name", "name"),
            "primaryEntityId" | "serviceId" => ("primaryEntityId", "serviceId"),
            "kind" => ("kind", "kind"),
            "statusCode" => ("statusCode", "statusCode"),
            "isRootSpan" => ("isRootSpan", "isRootSpan"),
            other => return Err(format!("Invalid groupBy: {other}")),
        };
        let metric = arg_str(args, "metric").unwrap_or("p95Duration");
        let order_expr = match metric {
            "count" => "spanCount DESC",
            "errorCount" => "errorCount DESC, p99DurationMs DESC",
            "avgDuration" => "avgDurationMs DESC",
            "minDuration" => "minDurationMs DESC",
            "maxDuration" => "maxDurationMs DESC",
            "p50Duration" => "p50DurationMs DESC",
            "p90Duration" => "p90DurationMs DESC",
            "p95Duration" => "p95DurationMs DESC",
            "p99Duration" => "p99DurationMs DESC",
            other => return Err(format!("Invalid metric: {other}")),
        };

        let mut conds = vec![
            format!("startTime >= parseDateTime64BestEffort('{start}')"),
            format!("startTime <= parseDateTime64BestEffort('{end}')"),
        ];
        if let Some(svc) = arg_uuid(args, "serviceId") {
            conds.push(format!("primaryEntityId = '{svc}'"));
        }
        if let Some(name) = arg_str(args, "nameSearchText").or_else(|| arg_str(args, "query")) {
            conds.push(format!(
                "positionCaseInsensitive(name, '{}') > 0",
                ch_escape(name)
            ));
        }
        if args.get("hasException").and_then(Value::as_bool) == Some(true) {
            conds.push("hasException = true".to_string());
        }
        if args.get("rootOnly").and_then(Value::as_bool) == Some(true) {
            conds.push("isRootSpan = true".to_string());
        }

        let (select_sql, group_sql) = if group_col == "name" {
            (
                "primaryEntityId AS serviceId, name, count() AS spanCount, \
                 avg(durationUnixNano) / 1000000.0 AS avgDurationMs, \
                 min(durationUnixNano) / 1000000.0 AS minDurationMs, \
                 max(durationUnixNano) / 1000000.0 AS maxDurationMs, \
                 quantile(0.50)(durationUnixNano) / 1000000.0 AS p50DurationMs, \
                 quantile(0.90)(durationUnixNano) / 1000000.0 AS p90DurationMs, \
                 quantile(0.95)(durationUnixNano) / 1000000.0 AS p95DurationMs, \
                 quantile(0.99)(durationUnixNano) / 1000000.0 AS p99DurationMs, \
                 countIf(statusCode = 2) AS errorCount"
                    .to_string(),
                "primaryEntityId, name".to_string(),
            )
        } else {
            (
                format!(
                    "{group_col} AS {group_alias}, count() AS spanCount, \
                     avg(durationUnixNano) / 1000000.0 AS avgDurationMs, \
                     min(durationUnixNano) / 1000000.0 AS minDurationMs, \
                     max(durationUnixNano) / 1000000.0 AS maxDurationMs, \
                     quantile(0.50)(durationUnixNano) / 1000000.0 AS p50DurationMs, \
                     quantile(0.90)(durationUnixNano) / 1000000.0 AS p90DurationMs, \
                     quantile(0.95)(durationUnixNano) / 1000000.0 AS p95DurationMs, \
                     quantile(0.99)(durationUnixNano) / 1000000.0 AS p99DurationMs, \
                     countIf(statusCode = 2) AS errorCount"
                ),
                group_col.to_string(),
            )
        };

        let query = ChSelectQuery::new(
            select_sql,
            SPANS_TABLE,
            conds,
            format!("GROUP BY {group_sql} ORDER BY {order_expr} LIMIT {limit}"),
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(
            json!({ "traces": rows, "groupBy": group_by, "metric": metric, "count": n }),
            n,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_and_exponential_histogram_quantiles_interpolate_accurately() {
        // Explicit histogram: 10 in [0, 10], 30 in [10, 50], 60 in [50, 100] -> total 100
        let bounds = [10.0, 50.0, 100.0];
        let counts = [10, 30, 60, 0];
        let p50 =
            estimate_explicit_histogram_quantile(0.50, &counts, &bounds, Some(0.0), Some(100.0));
        let p90 =
            estimate_explicit_histogram_quantile(0.90, &counts, &bounds, Some(0.0), Some(100.0));
        assert!(
            p50.is_some_and(|v| (v - 58.3333).abs() < 0.05),
            "p50={p50:?}"
        );
        assert!(
            p90.is_some_and(|v| (v - 91.6667).abs() < 0.05),
            "p90={p90:?}"
        );

        // ExponentialHistogram: scale=0 (base=2), pos_offset=0 -> buckets [1,2), [2,4), [4,8)
        let exp_p50 = estimate_exp_histogram_quantile(0.50, 0, 0, 0, &[10, 30, 60], 0, &[]);
        let exp_p95 = estimate_exp_histogram_quantile(0.95, 0, 0, 0, &[10, 30, 60], 0, &[]);
        assert!(
            exp_p50.is_some_and(|v| (4.0..=5.0).contains(&v)),
            "exp_p50={exp_p50:?}"
        );
        assert!(
            exp_p95.is_some_and(|v| (7.0..=8.0).contains(&v)),
            "exp_p95={exp_p95:?}"
        );
    }

    #[test]
    fn metric_agg_attribute_and_group_by_parsers_enforce_all_bounds() -> Result<(), String> {
        assert_eq!(MetricAgg::parse(Some("P50"))?, MetricAgg::P50);
        assert_eq!(MetricAgg::parse(Some("P75"))?, MetricAgg::P75);
        assert_eq!(MetricAgg::parse(Some("P90"))?, MetricAgg::P90);
        assert!(MetricAgg::parse(Some("Bogus")).is_err());

        let attrs = parse_attribute_filters(
            &json!({ "attributes": { "state": "user", "core": 0, "ok": true } }),
        )?;
        assert_eq!(attrs.len(), 3);
        assert!(parse_attribute_filters(&json!({ "attributes": "nope" })).is_err());

        let gb = parse_group_by(&json!({ "groupBy": ["state", "state", "host"] }))?;
        assert_eq!(gb, vec!["state".to_string(), "host".to_string()]);
        assert!(parse_group_by(&json!({ "groupBy": ["a", "b", "c", "d"] })).is_err());

        // Cover every MetricAgg variant's parse / as_str / quantile / scalar_sql
        for (name, expected_q) in [
            ("Avg", None),
            ("Max", None),
            ("Min", None),
            ("Sum", None),
            ("Count", None),
            ("P50", Some(0.50)),
            ("P75", Some(0.75)),
            ("P90", Some(0.90)),
            ("P95", Some(0.95)),
            ("P99", Some(0.99)),
        ] {
            let agg = MetricAgg::parse(Some(name))?;
            assert_eq!(agg.as_str(), name);
            assert_eq!(agg.quantile(), expected_q);
            assert!(!agg.scalar_sql().is_empty());
        }

        // Attribute filter error branches
        assert!(parse_attribute_filters(&json!({ "attributes": null }))?.is_empty());
        assert!(parse_attribute_filters(&json!({ "attributes": { " ": "skip" } }))?.is_empty());
        let long_k = "k".repeat(MAX_ATTRIBUTE_KEY_LENGTH + 1);
        assert!(parse_attribute_filters(&json!({ "attributes": { long_k: "v" } })).is_err());
        let long_v = "v".repeat(MAX_ATTRIBUTE_VALUE_LENGTH + 1);
        assert!(parse_attribute_filters(&json!({ "attributes": { "k": long_v } })).is_err());
        assert!(parse_attribute_filters(&json!({ "attributes": { "k": [1, 2] } })).is_err());
        let mut too_many = Map::new();
        for i in 0..=MAX_ATTRIBUTE_FILTERS {
            too_many.insert(format!("k{i}"), json!("v"));
        }
        assert!(parse_attribute_filters(&json!({ "attributes": too_many })).is_err());

        // GroupBy edge cases
        assert!(parse_group_by(&json!({ "groupBy": null }))?.is_empty());
        assert!(parse_group_by(&json!({ "groupBy": "  " }))?.is_empty());
        assert_eq!(
            parse_group_by(&json!({ "groupBy": "region" }))?,
            vec!["region"]
        );
        assert!(parse_group_by(&json!({ "groupBy": [123] })).is_err());
        let long_gb = "g".repeat(MAX_ATTRIBUTE_KEY_LENGTH + 1);
        assert!(parse_group_by(&json!({ "groupBy": [long_gb] })).is_err());

        // Bucket sizing across all grouped and ungrouped time windows
        assert_eq!(
            choose_bucket_minutes(
                "2026-01-01T00:00:00Z",
                "2026-01-01T01:00:00Z",
                Some(10),
                false
            ),
            10
        );
        assert_eq!(choose_bucket_minutes("bad", "bad", None, false), 1);
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-01T00:30:00Z", None, true),
            1
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-01T03:00:00Z", None, true),
            5
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-01T10:00:00Z", None, true),
            15
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-01T20:00:00Z", None, true),
            30
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-02T12:00:00Z", None, true),
            60
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-20T00:00:00Z", None, true),
            1440
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-01T06:00:00Z", None, false),
            5
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-01T18:00:00Z", None, false),
            15
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-03T00:00:00Z", None, false),
            30
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-06T00:00:00Z", None, false),
            60
        );
        assert_eq!(
            choose_bucket_minutes("2026-01-01T00:00:00Z", "2026-01-20T00:00:00Z", None, false),
            1440
        );
        assert!(coalesced_attr_expr(&["state"]).contains("attributes['state']"));
        assert!(coalesced_attr_expr(&["state", "cpu.mode"]).contains("coalesce"));

        // HistogramBucketAccum merging & computing across explicit and exponential rows
        let mut exp_acc = HistogramBucketAccum::default();
        assert!(exp_acc.compute(MetricAgg::Avg).is_none());
        assert!(exp_acc.compute(MetricAgg::P50).is_none());
        exp_acc.absorb(&json!({
            "metricPointType": "ExponentialHistogram",
            "count": 10,
            "sum": 20.0,
            "min": -4.0,
            "max": 8.0,
            "scale": 0,
            "zeroCount": 2,
            "positiveOffset": 0,
            "positiveBucketCounts": [3, 3],
            "negativeOffset": 0,
            "negativeBucketCounts": [2]
        }));
        exp_acc.absorb(&json!({
            "metricPointType": "ExponentialHistogram",
            "count": 5,
            "sum": 10.0,
            "min": -8.0,
            "max": 16.0,
            "scale": 0,
            "zeroCount": 1,
            "positiveOffset": 0,
            "positiveBucketCounts": [1, 1, 1],
            "negativeOffset": 0,
            "negativeBucketCounts": [0, 1]
        }));
        assert_eq!(exp_acc.compute(MetricAgg::Count), Some(15.0));
        assert_eq!(exp_acc.compute(MetricAgg::Sum), Some(30.0));
        assert_eq!(exp_acc.compute(MetricAgg::Avg), Some(2.0));
        assert_eq!(exp_acc.compute(MetricAgg::Min), Some(-8.0));
        assert_eq!(exp_acc.compute(MetricAgg::Max), Some(16.0));
        assert!(exp_acc.compute(MetricAgg::P50).is_some());
        assert!(exp_acc.compute(MetricAgg::P95).is_some());

        let mut expl_acc = HistogramBucketAccum::default();
        expl_acc.absorb(&json!({
            "metricPointType": "Histogram",
            "count": 10,
            "sum": 100.0,
            "min": 1.0,
            "max": 20.0,
            "explicitBounds": [10.0, 20.0],
            "bucketCounts": [5, 5, 0]
        }));
        expl_acc.absorb(&json!({
            "metricPointType": "Histogram",
            "count": 10,
            "sum": 140.0,
            "min": 2.0,
            "max": 25.0,
            "explicitBounds": [10.0, 20.0],
            "bucketCounts": [2, 8, 0]
        }));
        assert_eq!(expl_acc.compute(MetricAgg::Count), Some(20.0));
        assert_eq!(expl_acc.compute(MetricAgg::Avg), Some(12.0));
        assert!(expl_acc.compute(MetricAgg::P75).is_some());
        assert!(estimate_explicit_histogram_quantile(0.5, &[0, 0], &[10.0], None, None).is_none());
        assert!(estimate_exp_histogram_quantile(0.5, 0, 0, 0, &[], 0, &[]).is_none());

        // Cover json_f64 / json_u64_vec string & negative parsing + build_series_summary
        assert_eq!(json_f64(Some(&json!("12.5"))), Some(12.5));
        assert_eq!(json_f64(Some(&json!(7))), Some(7.0));
        assert!(json_f64(Some(&json!("nan"))).is_none());
        assert_eq!(
            json_u64_vec(Some(&json!([5, -3, "12", "bad"]))),
            vec![5, 0, 12, 0]
        );
        let mut series_rows = vec![
            json!({ "bucket": "2026-01-01 00:00:00", "value": "not-a-num", "g0": "skip" }),
            json!({ "bucket": "2026-01-01 00:00:00", "value": 1.0, "g0": "" }),
            json!({ "bucket": "2026-01-01 00:01:00", "value": 3.0, "g0": "" }),
        ];
        for i in 0..12 {
            series_rows.push(json!({
                "bucket": "2026-01-01 00:00:00",
                "value": (i + 1) as f64 * 10.0,
                "g0": format!("s{i}")
            }));
        }
        let summary = build_series_summary(&series_rows, &["host".to_string()]);
        assert_eq!(summary.len(), MAX_GROUPED_SERIES);
        Ok(())
    }
}
