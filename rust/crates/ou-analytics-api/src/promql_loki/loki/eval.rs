//! Works out LogQL metric queries (`LogQLEngine.ts`): each range aggregation is counted over its
//! logs, and the PromQL evaluator works out the expression around them.

use super::super::*;
use super::labels::{
    append_label_value_matcher_sql, label_value_sql, logql_labels_of, row_severity_number,
    DETECTED_LEVEL_SQL,
};
use super::parser::{LogMetricFn, LogQLMetricAst, LogQLRangeAgg};
use super::pipeline::{
    room_for_lines, run_log_unwrap, run_rich_pipeline, series_of, too_much_of_lines, RichLogStage,
    LOGQL_ERROR_LABEL,
};
use super::source::{LogRange, LogRows, LogSource, LOG_COLUMNS};
use super::windows::{SeriesTally, Tally, Windows};
use ou_config::{each_once, TextRoom};
use std::time::Duration;

/// Overall wall-clock deadline shared across all range reads of one LogQL metric query.
const LOGQL_METRIC_READ_TIMEOUT: Duration = Duration::from_secs(30);

const LOGQL_METRIC_TIMEOUT_MESSAGE: &str = "Reading the logs took longer than 30 seconds. \
    Shorten the time range, add label matchers, or simplify the expression.";

/// The most counts one range aggregation reads: one for each set of labels and time.
const MAX_COUNTS: usize = 200_000;

/// The most logs one range aggregation reads, where ClickHouse cannot count them.
const MAX_LINES: usize = 100_000;

/// The most series a metric query answers, as in Loki.
const MAX_SERIES: usize = 500;

/// Whether ClickHouse can count the logs of `range`: their pipeline is line filters, `drop` and
/// `keep`, nothing it would have to run itself.
fn is_counted_at_source(range: &LogQLRangeAgg) -> bool {
    if range.unwrap.is_some() || !range.op.is_line_range_op() {
        return false;
    }
    range.selector.stages.iter().all(|s| {
        matches!(
            s,
            RichLogStage::LineFilter(_) | RichLogStage::Drop(_) | RichLogStage::Keep(_)
        )
    })
}

/// The labels that the logs of each range are counted by, those of one grouping behind those of
/// another: none where all of them are needed.
type NeededLabels = BTreeMap<String, Option<Vec<String>>>;

fn merge_needed_labels(out: &mut NeededLabels, name: &str, labels: Option<&LabelNames>) {
    let needed = out
        .entry(name.to_string())
        .or_insert_with(|| Some(Vec::new()));
    match (needed.as_mut(), labels) {
        (Some(needed), Some(labels)) => needed.extend(labels.iter().cloned()),
        _ => *needed = None,
    }
}

fn collect_needed_labels(expr: &RichPromExpr, out: &mut NeededLabels) {
    match expr {
        RichPromExpr::Aggregation {
            grouping: Some(Grouping::By(cols)),
            param: None,
            expr: inner,
            ..
        } => {
            if let RichPromExpr::VectorSelector(vs) = inner.as_ref() {
                if let Some(ref name) = vs.selector.metric_name {
                    merge_needed_labels(out, name, Some(cols));
                }
            } else {
                collect_needed_labels(inner, out);
            }
        }
        RichPromExpr::Aggregation {
            grouping: None,
            param: None,
            expr: inner,
            ..
        } => {
            if let RichPromExpr::VectorSelector(vs) = inner.as_ref() {
                if let Some(ref name) = vs.selector.metric_name {
                    merge_needed_labels(out, name, Some(&LabelNames::default()));
                }
            } else {
                collect_needed_labels(inner, out);
            }
        }
        RichPromExpr::VectorSelector(vs) => {
            if let Some(ref name) = vs.selector.metric_name {
                merge_needed_labels(out, name, None);
            }
        }
        RichPromExpr::Aggregation { expr: inner, .. } | RichPromExpr::UnaryNeg(inner) => {
            collect_needed_labels(inner, out);
        }
        RichPromExpr::Binary { lhs, rhs, .. } => {
            collect_needed_labels(lhs, out);
            collect_needed_labels(rhs, out);
        }
        RichPromExpr::Call { args, .. } => {
            for a in args {
                collect_needed_labels(a, out);
            }
        }
        RichPromExpr::Subquery { expr: inner, .. } => {
            collect_needed_labels(inner, out);
        }
        _ => {}
    }
}

/// The labels of what `absent_over_time` answers: those that its selector gives a value and has no
/// other matcher for, wherever that stands (Loki's `AbsentLabels`).
fn labels_of_an_absence(stream: &SelectorTest) -> LabelMap {
    let mut labels = LabelMap::new();
    let mut with_more = BTreeSet::new();
    for matcher in &stream.matchers {
        if matcher.op != MatchOp::Eq || labels.contains_key(&matcher.label) {
            with_more.insert(&matcher.label);
        } else if !matcher.value.is_empty() {
            labels.insert(matcher.label.clone(), matcher.value.clone());
        }
    }
    labels.retain(|label, _| !with_more.contains(label));
    labels
}

fn apply_drop_keep(stages: &[RichLogStage], labels: &mut LabelMap) {
    for st in stages {
        match st {
            RichLogStage::Drop(names) => labels.retain(|name, _| !names.contains(name)),
            RichLogStage::Keep(names) => labels.retain(|name, _| names.contains(name)),
            _ => {}
        }
    }
}

/// One log of a range aggregation: when it was written, in milliseconds rounded up, so that a
/// window of whole milliseconds holds it exactly, what it counts for, and the bytes of its line.
struct LogSample {
    ts_ms: i64,
    value: f64,
    bytes: f64,
}

/// What a range aggregation answers for the logs of one window.
fn aggregate_window(range: &LogQLRangeAgg, window: &[LogSample]) -> Option<f64> {
    let (first, last) = (window.first()?, window.last()?);
    let count = window.len() as f64;
    let values = || window.iter().map(|sample| sample.value);
    let bytes = || window.iter().map(|sample| sample.bytes).sum::<f64>();
    Some(match range.op {
        LogMetricFn::CountOverTime => count,
        LogMetricFn::BytesOverTime => bytes(),
        LogMetricFn::BytesRate => bytes() / range_seconds(range),
        LogMetricFn::AbsentOverTime => 1.0,
        LogMetricFn::Rate => values().sum::<f64>() / range_seconds(range),
        LogMetricFn::SumOverTime => values().sum(),
        LogMetricFn::AvgOverTime => values().sum::<f64>() / count,
        LogMetricFn::MinOverTime => values().fold(f64::INFINITY, f64::min),
        LogMetricFn::MaxOverTime => values().fold(f64::NEG_INFINITY, f64::max),
        LogMetricFn::FirstOverTime => first.value,
        LogMetricFn::LastOverTime => last.value,
        LogMetricFn::StdvarOverTime | LogMetricFn::StddevOverTime => {
            let mean = values().sum::<f64>() / count;
            let variance = values().map(|v| (v - mean) * (v - mean)).sum::<f64>() / count;
            if range.op == LogMetricFn::StddevOverTime {
                variance.sqrt()
            } else {
                variance
            }
        }
        LogMetricFn::QuantileOverTime => {
            let mut values: Vec<f64> = values().collect();
            sample_quantile(range.parameter.unwrap_or(0.5), &mut values)?
        }
    })
}

fn range_seconds(range: &LogQLRangeAgg) -> f64 {
    range.range_ms as f64 / 1_000.0
}

/// The logs of a range aggregation as they were read, by their labels.
enum RangeLogs {
    /// How many are in its windows: ClickHouse counted them.
    Counted(Vec<(LabelMap, SeriesTally)>),
    /// Each of them, oldest first: ClickHouse cannot run their pipeline.
    Read(Vec<(LabelMap, Vec<LogSample>)>),
}

/// The series `range` answers at `times_ms` for its `logs`.
fn answer_range(
    range: &LogQLRangeAgg,
    logs: RangeLogs,
    times_ms: &[i64],
    counted: &SampleCount,
    time: &WorkTime,
) -> Result<Vec<RawSeries>, PromEvalError> {
    let mut all = Vec::new();
    let mut add = |labels: LabelMap, samples: Vec<SamplePoint>| {
        if !samples.is_empty() {
            counted.add(samples.len())?;
            all.push(RawSeries {
                labels,
                samples,
                stale_timestamps_ms: Vec::new(),
            });
        }
        Ok::<(), PromEvalError>(())
    };
    match logs {
        RangeLogs::Counted(series) => {
            let value_of = |Tally { lines, bytes }| match range.op {
                LogMetricFn::Rate => lines / range_seconds(range),
                LogMetricFn::BytesOverTime => bytes,
                LogMetricFn::BytesRate => bytes / range_seconds(range),
                _ => lines,
            };
            for (labels, tally) in series {
                let windows = tally.windows();
                time.spend(windows.len())?;
                let samples = windows.into_iter().filter_map(|(window, tally)| {
                    let ts_ms = *times_ms.get(window)?;
                    let value = value_of(tally);
                    Some(SamplePoint { ts_ms, value })
                });
                add(labels, samples.collect())?;
            }
        }
        RangeLogs::Read(series) => {
            for (labels, logs) in series {
                let mut samples = Vec::new();
                for &ts_ms in times_ms {
                    let until = ts_ms.saturating_sub(range.offset_ms);
                    let after = until.saturating_sub(range.range_ms);
                    let start = logs.partition_point(|log| log.ts_ms <= after);
                    let end = logs.partition_point(|log| log.ts_ms <= until);
                    let window = logs.get(start..end).unwrap_or_default();
                    time.spend(window.len() + 1)?;
                    if let Some(value) = aggregate_window(range, window) {
                        samples.push(SamplePoint { ts_ms, value });
                    }
                }
                add(labels, samples)?;
            }
        }
    }
    if range.op != LogMetricFn::AbsentOverTime {
        return Ok(all);
    }

    // 1 at each time whose window holds no log.
    let samples = all.iter().flat_map(|series| &series.samples);
    let with_logs: BTreeSet<i64> = samples.map(|sample| sample.ts_ms).collect();
    let without = times_ms.iter().filter(|ts_ms| !with_logs.contains(*ts_ms));
    let samples: Vec<_> = without
        .map(|&ts_ms| SamplePoint { ts_ms, value: 1.0 })
        .collect();
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    Ok(vec![RawSeries {
        labels: labels_of_an_absence(&range.selector.stream),
        samples,
        stale_timestamps_ms: Vec::new(),
    }])
}

/// Counts the logs in `windows` that `range` selects by the labels `needed_labels` or, without a
/// list, by all of them.
fn counts_statement(
    source: LogSource<'_>,
    range: &LogQLRangeAgg,
    windows: Windows,
    needed_labels: Option<&[String]>,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT ");
    windows.append_columns(&mut stmt);
    stmt.push_sql(
        ", toFloat64(count()) AS lines, toFloat64(sum(length(coalesce(body, '')))) AS bytes",
    );
    let mut group_by = "started, ended".to_string();
    match needed_labels {
        Some(labels) => {
            for (place, label) in labels.iter().enumerate() {
                stmt.push_sql(&format!(", {} AS label_{place}", label_value_sql(label)));
                group_by.push_str(&format!(", label_{place}"));
            }
        }
        None => {
            stmt.push_sql(&format!(", attributes, {DETECTED_LEVEL_SQL} AS level"));
            group_by.push_str(", attributes, level");
        }
    }
    stmt.push_sql(" FROM ");
    source.append_logs(&mut stmt, &range.selector, LogRange::Windows(windows));
    for matcher in &range.selector.stream.matchers {
        append_label_value_matcher_sql(&mut stmt, matcher);
    }
    stmt.push_sql(&format!(
        " GROUP BY {group_by} LIMIT {}",
        MAX_COUNTS.saturating_add(1)
    ));
    stmt
}

/// The labels a row of [`counts_statement`] was counted by.
fn counted_labels(row: &Value, needed_labels: Option<&[String]>) -> LabelMap {
    let Some(labels) = needed_labels else {
        let attributes = row.get("attributes").and_then(Value::as_object);
        let level = row.get("level").and_then(Value::as_str);
        return logql_labels_of(attributes, None, level);
    };
    let value_of = |place: usize| row.get(format!("label_{place}")).and_then(Value::as_str);
    labels
        .iter()
        .enumerate()
        .filter_map(|(place, label)| {
            let value = value_of(place).filter(|value| !value.is_empty())?;
            Some((label.clone(), value.to_string()))
        })
        .collect()
}

/// The logs of a range aggregation that ClickHouse counts.
async fn count_at_source(
    source: LogSource<'_>,
    range: &LogQLRangeAgg,
    times_ms: &[i64],
    needed_labels: Option<Vec<String>>,
    room: Arc<TextRoom>,
) -> Result<RangeLogs, PromEvalError> {
    let windows = Windows::of(range, times_ms)?;
    let needed_labels = if range.op == LogMetricFn::AbsentOverTime {
        Some(Vec::new())
    } else {
        needed_labels
    };
    let stmt = counts_statement(source, range, windows, needed_labels.as_deref());
    let stages = range.selector.stages.clone();

    let count = move |rows: &mut LogRows<'_>| {
        let mut read = 0_usize;
        let mut tallies: BTreeMap<String, (LabelMap, SeriesTally)> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            read += 1;
            if read > MAX_COUNTS {
                return Err(PromEvalError::Execution(
                    "the query counts more than 200,000 label sets and time buckets. Aggregate \
                     it, such as sum by (level) (...), add label matchers, or shorten the time \
                     range."
                        .to_string(),
                ));
            }
            let mut labels = counted_labels(&row, needed_labels.as_deref());
            apply_drop_keep(&stages, &mut labels);
            let tally = series_of(&mut tallies, labels, &room).map_err(too_much_of_lines)?;
            tally.add(&row);
        }
        Ok(RangeLogs::Counted(tallies.into_values().collect()))
    };
    source.work_through(&stmt, count).await
}

/// When a log was written, in milliseconds rounded up.
fn log_time_ms(row: &Value) -> Option<i64> {
    let ns = row.get("timeUnixNano")?;
    let ns = ns
        .as_u64()
        .or_else(|| ns.as_str().and_then(|ns| ns.parse().ok()))?;
    i64::try_from(ns.div_ceil(1_000_000)).ok()
}

/// The labels a log is counted by and what it counts for, unless its pipeline leaves it out.
fn log_sample(
    row: &Value,
    range: &LogQLRangeAgg,
    room: &TextRoom,
) -> Result<Option<(LabelMap, LogSample)>, PromEvalError> {
    let labels = logql_labels_of(
        row.get("attributes").and_then(Value::as_object),
        row_severity_number(row),
        row.get("severityText").and_then(Value::as_str),
    );
    if !range.selector.stream.accepts(&labels) {
        return Ok(None);
    }
    let body = row.get("body").and_then(Value::as_str).unwrap_or("");
    let made = run_rich_pipeline(&range.selector.stages, body.to_string(), labels, room);
    let Some((line, labels)) = made.map_err(too_much_of_lines)? else {
        return Ok(None);
    };
    let (value, labels) = match &range.unwrap {
        Some(unwrap) => match run_log_unwrap(unwrap, labels) {
            Some(unwrapped) => unwrapped,
            None => return Ok(None),
        },
        None => (1.0, labels),
    };
    if let Some(error) = labels.get(LOGQL_ERROR_LABEL).filter(|s| !s.is_empty()) {
        return Err(PromEvalError::BadData(format!(
            "pipeline error {error}; filter error lines out with `| __error__=\"\"`"
        )));
    }
    let labels = match &range.grouping {
        Some(grouping) => project_group_labels(&labels, Some(grouping)),
        None => labels,
    };
    let Some(ts_ms) = log_time_ms(row) else {
        return Ok(None);
    };
    let bytes = line.len() as f64;
    Ok(Some((
        labels,
        LogSample {
            ts_ms,
            value,
            bytes,
        },
    )))
}

/// The logs of a range aggregation whose pipeline is run here.
async fn read_logs(
    source: LogSource<'_>,
    range: &LogQLRangeAgg,
    times_ms: &[i64],
    room: Arc<TextRoom>,
) -> Result<RangeLogs, PromEvalError> {
    let windows = Windows::of(range, times_ms)?;
    let mut stmt = Statement::from_sql(format!("SELECT {LOG_COLUMNS} FROM "));
    source.append_logs(&mut stmt, &range.selector, LogRange::Windows(windows));
    stmt.push_sql(&format!(" LIMIT {}", MAX_LINES.saturating_add(1)));
    let range = range.clone();

    let read = move |rows: &mut LogRows<'_>| {
        let mut read = 0_usize;
        let mut logs: BTreeMap<String, (LabelMap, Vec<LogSample>)> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            read += 1;
            if read > MAX_LINES {
                return Err(PromEvalError::Execution(
                    "the query reads more than 100,000 log lines. Add label matchers or line \
                     filters, shorten the time range, or count with line filters alone, which \
                     OneUptime counts where the logs are."
                        .to_string(),
                ));
            }
            if let Some((labels, sample)) = log_sample(&row, &range, &room)? {
                let of_series = series_of(&mut logs, labels, &room);
                of_series.map_err(too_much_of_lines)?.push(sample);
            }
        }
        for (_, samples) in logs.values_mut() {
            samples.sort_by_key(|sample| sample.ts_ms);
        }
        Ok(RangeLogs::Read(logs.into_values().collect()))
    };
    source.work_through(&stmt, read).await
}

/// Reads the logs of a metric query's range aggregations, and answers with what `answer_of` makes
/// of the expression around them at `times_ms`, which are a step apart.
pub(super) async fn answer_logql_metric(
    source: LogSource<'_>,
    query: LogQLMetricAst,
    times_ms: Vec<i64>,
    answer_of: fn(Evaluation<'_>, &[i64]) -> Result<String, PromEvalError>,
) -> Result<String, PromEvalError> {
    let mut needed = BTreeMap::new();
    collect_needed_labels(&query.expr, &mut needed);
    // For what all of them make of their logs, and for the labels they keep.
    let room = Arc::new(room_for_lines());
    let deadline = tokio::time::Instant::now() + LOGQL_METRIC_READ_TIMEOUT;
    let mut logs = Vec::with_capacity(query.ranges.len());
    for range in &query.ranges {
        let room = Arc::clone(&room);
        let read = async {
            if is_counted_at_source(range) {
                let labels = needed.remove(&range.series_name).flatten();
                let labels = labels.map(each_once);
                count_at_source(source, range, &times_ms, labels, room).await
            } else {
                read_logs(source, range, &times_ms, room).await
            }
        };
        let batch = tokio::time::timeout_at(deadline, read)
            .await
            .map_err(|_| PromEvalError::Timeout(LOGQL_METRIC_TIMEOUT_MESSAGE.to_string()))??;
        logs.push(batch);
    }

    work_out(move |time| {
        let counted = SampleCount::default();
        let mut by_name: BTreeMap<String, Vec<RawSeries>> = BTreeMap::new();
        for (range, logs) in query.ranges.iter().zip(logs) {
            let series = answer_range(range, logs, &times_ms, &counted, time)?;
            let named = by_name.entry(range.series_name.clone());
            named.or_default().extend(series);
        }
        let series = SeriesBySelector::named(by_name);
        let first_ms = times_ms.first().copied().unwrap_or_default();
        let last_ms = times_ms.last().copied().unwrap_or(first_ms);
        // Each series has a sample at each time and none between, so the expression reads the one
        // at its time, never an earlier one: it looks back 1 ms.
        let evaluation = Evaluation::of(&query.expr, &series, (first_ms, last_ms), time)
            .looking_back(1)
            .answering_at_most(MAX_SERIES);
        answer_of(evaluation, &times_ms)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::loki::parser::{parse_logql_ast, LogQLAst};
    use std::time::Instant;

    /// Two groupings of the same logs are counted together, by the labels that either names: a
    /// request has room for more than a hundred thousand of them.
    #[test]
    fn the_labels_that_groupings_need_are_gathered_in_a_moment() -> Result<(), String> {
        let named = |from: usize| {
            let labels = (from..from + 60_000).map(|place| format!("n{place:06}"));
            labels.collect::<Vec<_>>().join(",")
        };
        let logs = r#"count_over_time({app="api"}[5m])"#;
        let query = format!(
            "sum by ({}) ({logs}) + sum by ({}) ({logs})",
            named(0),
            named(50_000)
        );
        let LogQLAst::Metric(query) = parse_logql_ast(&query)? else {
            return Err("a metric query".to_string());
        };
        let started = Instant::now();
        let mut needed = BTreeMap::new();
        collect_needed_labels(&query.expr, &mut needed);
        let counted: Vec<Option<usize>> = needed
            .into_values()
            .map(|labels| labels.map(|labels| each_once(labels).len()))
            .collect();
        let took = started.elapsed();
        assert_eq!(counted, [Some(110_000)]);
        assert!(took < Duration::from_secs(20), "{took:?}");
        Ok(())
    }
}
