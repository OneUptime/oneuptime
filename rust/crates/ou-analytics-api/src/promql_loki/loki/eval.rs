//! Works out LogQL metric queries (`LogQLEngine.ts`): each range aggregation is counted over its
//! logs, and the PromQL evaluator works out the expression around them.

use super::super::*;
use super::labels::{
    append_label_value_matcher_sql, label_value_sql, logql_labels_of, matches_all_labels,
    row_severity_number, DETECTED_LEVEL_SQL,
};
use super::parser::{LogMetricFn, LogQLMetricAst, LogQLRangeAgg};
use super::pipeline::{
    room_for_lines, run_log_unwrap, run_rich_pipeline, series_of, too_much_of_lines, RichLogStage,
    LOGQL_ERROR_LABEL,
};
use super::source::{LogSource, LOG_COLUMNS};
use super::windows::{SeriesTally, Tally, Windows};
use ou_config::TextRoom;

/// The most counts one range aggregation reads: one for each set of labels and time.
const MAX_COUNTS: usize = 200_000;

/// The most logs one range aggregation reads, where ClickHouse cannot count them.
const MAX_LINES: usize = 100_000;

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

fn collect_needed_labels(expr: &RichPromExpr, out: &mut BTreeMap<String, Vec<String>>) {
    match expr {
        RichPromExpr::Aggregation {
            grouping: Some(Grouping::By(cols)),
            param: None,
            expr: inner,
            ..
        } => {
            if let RichPromExpr::VectorSelector(vs) = inner.as_ref() {
                if let Some(ref name) = vs.selector.metric_name {
                    out.insert(name.clone(), cols.clone());
                }
            }
            collect_needed_labels(inner, out);
        }
        RichPromExpr::Aggregation {
            grouping: None,
            param: None,
            expr: inner,
            ..
        } => {
            if let RichPromExpr::VectorSelector(vs) = inner.as_ref() {
                if let Some(ref name) = vs.selector.metric_name {
                    out.insert(name.clone(), Vec::new());
                }
            }
            collect_needed_labels(inner, out);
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
        _ => {}
    }
}

fn equality_labels(matchers: &[LabelMatcher]) -> LabelMap {
    let mut out = LabelMap::new();
    for m in matchers {
        if m.op == MatchOp::Eq {
            out.entry(m.name.clone()).or_insert_with(|| m.value.clone());
        }
    }
    out
}

fn apply_drop_keep(stages: &[RichLogStage], labels: &mut LabelMap) {
    for st in stages {
        match st {
            RichLogStage::Drop(names) => {
                for n in names {
                    labels.remove(n);
                }
            }
            RichLogStage::Keep(names) => {
                labels.retain(|k, _| names.iter().any(|keep| keep == k));
            }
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

/// The series of a query's range aggregations, by the names its expression knows them by.
struct RangeSeries {
    by_name: BTreeMap<String, Vec<RawSeries>>,
    samples: usize,
    /// For what all of them make of their logs, and for the labels they keep.
    room: TextRoom,
}

impl RangeSeries {
    fn new() -> Self {
        Self {
            by_name: BTreeMap::new(),
            samples: 0,
            room: room_for_lines(),
        }
    }

    /// Adds a series of `range`, unless it has no sample.
    fn add(
        &mut self,
        range: &LogQLRangeAgg,
        labels: LabelMap,
        samples: Vec<SamplePoint>,
    ) -> Result<(), PromEvalError> {
        self.samples += samples.len();
        if self.samples > MAX_SAMPLES {
            return Err(too_many_samples());
        }
        let series = self.by_name.entry(range.series_name.clone()).or_default();
        if !samples.is_empty() {
            series.push(RawSeries {
                labels,
                samples,
                stale_timestamps_ms: Vec::new(),
                is_delta: false,
            });
        }
        Ok(())
    }

    /// Adds what `absent_over_time` answers: 1 at each of `times_ms` whose window has no log.
    fn add_absent(
        &mut self,
        range: &LogQLRangeAgg,
        times_ms: &[i64],
        has_logs: impl Fn(usize) -> bool,
    ) -> Result<(), PromEvalError> {
        let samples = times_ms
            .iter()
            .enumerate()
            .filter(|(window, _)| !has_logs(*window))
            .map(|(_, &ts_ms)| SamplePoint { ts_ms, value: 1.0 })
            .collect();
        self.add(range, equality_labels(&range.selector.matchers), samples)
    }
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
    source.append_logs(&mut stmt, &range.selector, windows.logs());
    for matcher in &range.selector.matchers {
        append_label_value_matcher_sql(&mut stmt, matcher);
    }
    windows.append_filter(&mut stmt);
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

/// Adds the series of a range aggregation whose logs ClickHouse counts.
async fn count_at_source(
    source: LogSource<'_>,
    range: &LogQLRangeAgg,
    times_ms: &[i64],
    needed_labels: Option<&[String]>,
    out: &mut RangeSeries,
) -> Result<(), PromEvalError> {
    let windows = Windows::of(range, times_ms)?;
    let is_absent = range.op == LogMetricFn::AbsentOverTime;
    let needed_labels = if is_absent {
        Some(&[][..])
    } else {
        needed_labels
    };
    let stmt = counts_statement(source, range, windows, needed_labels);

    let mut rows = source.rows(&stmt).await?;
    let mut read = 0_usize;
    let mut tallies: BTreeMap<String, (LabelMap, SeriesTally)> = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        read += 1;
        if read > MAX_COUNTS {
            return Err(PromEvalError::Execution(
                "the query counts more than 200,000 label sets and time buckets. Aggregate it, \
                 such as sum by (level) (...), add label matchers, or shorten the time range."
                    .to_string(),
            ));
        }
        let mut labels = counted_labels(&row, needed_labels);
        apply_drop_keep(&range.selector.stages, &mut labels);
        let tally = series_of(&mut tallies, labels, &out.room).map_err(too_much_of_lines)?;
        tally.add(&row);
    }

    if is_absent {
        let windows = tallies.into_values().flat_map(|(_, tally)| tally.windows());
        let with_logs: BTreeSet<usize> = windows.map(|(window, _)| window).collect();
        return out.add_absent(range, times_ms, |window| with_logs.contains(&window));
    }
    let value_of = |Tally { lines, bytes }| match range.op {
        LogMetricFn::Rate => lines / range_seconds(range),
        LogMetricFn::BytesOverTime => bytes,
        LogMetricFn::BytesRate => bytes / range_seconds(range),
        _ => lines,
    };
    for (labels, tally) in tallies.into_values() {
        let samples = tally.windows().into_iter().filter_map(|(window, tally)| {
            let ts_ms = *times_ms.get(window)?;
            let value = value_of(tally);
            Some(SamplePoint { ts_ms, value })
        });
        out.add(range, labels, samples.collect())?;
    }
    Ok(())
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
    if !matches_all_labels(&labels, &range.selector.matchers) {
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

/// Adds the series of a range aggregation whose logs are read here: ClickHouse cannot run their
/// pipeline.
async fn count_here(
    source: LogSource<'_>,
    range: &LogQLRangeAgg,
    times_ms: &[i64],
    out: &mut RangeSeries,
) -> Result<(), PromEvalError> {
    let windows = Windows::of(range, times_ms)?;
    let mut stmt = Statement::from_sql(format!("SELECT {LOG_COLUMNS} FROM "));
    source.append_logs(&mut stmt, &range.selector, windows.logs());
    windows.append_filter(&mut stmt);
    stmt.push_sql(&format!(" LIMIT {}", MAX_LINES.saturating_add(1)));

    let mut rows = source.rows(&stmt).await?;
    let mut read = 0_usize;
    let mut logs: BTreeMap<String, (LabelMap, Vec<LogSample>)> = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        read += 1;
        if read > MAX_LINES {
            return Err(PromEvalError::Execution(
                "the query reads more than 100,000 log lines. Add label matchers or line \
                 filters, shorten the time range, or count with line filters alone, which \
                 OneUptime counts where the logs are."
                    .to_string(),
            ));
        }
        if let Some((labels, sample)) = log_sample(&row, range, &out.room)? {
            let of_series = series_of(&mut logs, labels, &out.room);
            of_series.map_err(too_much_of_lines)?.push(sample);
        }
    }
    for (_, samples) in logs.values_mut() {
        samples.sort_by_key(|sample| sample.ts_ms);
    }

    let window_at = |samples: &[LogSample], ts_ms: i64| {
        let until = ts_ms.saturating_sub(range.offset_ms);
        let after = until.saturating_sub(range.range_ms);
        let end = samples.partition_point(|sample| sample.ts_ms <= until);
        samples.partition_point(|sample| sample.ts_ms <= after)..end
    };
    if range.op == LogMetricFn::AbsentOverTime {
        return out.add_absent(range, times_ms, |window| {
            let ts_ms = times_ms.get(window).copied().unwrap_or_default();
            logs.values()
                .any(|(_, samples)| !window_at(samples, ts_ms).is_empty())
        });
    }
    for (labels, logs) in logs.into_values() {
        let samples = times_ms.iter().filter_map(|&ts_ms| {
            let window = logs.get(window_at(&logs, ts_ms))?;
            let value = aggregate_window(range, window)?;
            Some(SamplePoint { ts_ms, value })
        });
        out.add(range, labels, samples.collect())?;
    }
    Ok(())
}

/// Works out a metric query at `times_ms`, which are a step apart: its range aggregations first,
/// then the expression around them.
pub(super) async fn eval_logql_metric(
    source: LogSource<'_>,
    query: &LogQLMetricAst,
    times_ms: &[i64],
) -> Result<EvalValue, PromEvalError> {
    let mut needed = BTreeMap::new();
    collect_needed_labels(&query.expr, &mut needed);

    let mut series = RangeSeries::new();
    for range in &query.ranges {
        if is_counted_at_source(range) {
            let labels = needed.get(&range.series_name).map(Vec::as_slice);
            count_at_source(source, range, times_ms, labels, &mut series).await?;
        } else {
            count_here(source, range, times_ms, &mut series).await?;
        }
    }

    let first_ms = times_ms.first().copied().unwrap_or_default();
    let last_ms = times_ms.last().copied().unwrap_or(first_ms);
    // Each series has a sample at each time and none between, so the expression reads the one at
    // its time, never an earlier one: it looks back 1 ms.
    let ctx = EvalContext::in_memory(&series.by_name, first_ms, last_ms, 1);
    eval_rich_prom_expr(&ctx, &query.expr, times_ms).await
}
