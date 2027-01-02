//! What the Insights tabs of the Traces and the Metrics Explorer say of a time range: what each
//! service sent in it, how its requests did, and which requests are worth a look. A range that
//! holds too much for one read is answered by its newest part, and the answer says which.

use super::*;
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use std::time::{Duration, Instant};

/// The most spans that are counted at once, unless the operator allows fewer.
const MOST_SPANS: u64 = 100_000_000;
/// How long one read may take before a shorter part of the range is read, and how long the tab
/// may have waited when it begins with one more: three reads that took too long.
const SECONDS_OF_A_READ: u32 = 15;
const LONGEST_WAIT: Duration = Duration::from_secs(40);
/// How many times shorter the part is that is read next.
const SHORTER: i32 = 4;
const MOST_READS: usize = 40;

/// How many traces a list of the tab has.
const LISTED_TRACES: usize = 8;
/// How many of the longest traces are looked at to tell the slowest.
const LONGEST_TRACES: usize = 32;
/// In how many spans the traces of a list are looked for at a time.
const SPANS_LOOKED_AT: usize = 1_000;

const FAILED: u64 = 2;
/// The durations that a percentile is of. A span with none was never ended.
const DURATIONS: &str = "(durationUnixNano, durationUnixNano > 0) AS took";

/// The metrics by the minute they were sent in, a row for each metric of a resource.
const METRICS_BY_MINUTE: SignalSpec = SignalSpec {
    table: "MetricItemAggMV1m",
    ts_col: "bucketTime",
    ..SIG_METRIC
};
const SECONDS_PER_MINUTE: i64 = 60;

/// Reads what `statement` asks of the range of `req`. Where that is too much for one read, `req`
/// becomes a request for the newest part of the range that is not. A part with nothing in it says
/// nothing, so what lies before it is read then.
async fn read_newest_part(
    client: &ClickHouseClient,
    req: &mut ScopedSignalRequest,
    settings: &QuerySettings,
    statement: impl Fn(&ScopedSignalRequest) -> Result<Statement, AnalyticsApiError>,
) -> Result<Vec<Value>, AnalyticsApiError> {
    let begun = req.start;
    let started = Instant::now();
    let mut reads = 1;
    loop {
        let asked = statement(req)?;
        let read = client.query_statement_json_values(&asked, settings).await;
        let may_read_on = reads < MOST_READS && started.elapsed() < LONGEST_WAIT;
        match read {
            Ok(rows) if may_read_on && rows.is_empty() && req.start > begun => {
                (req.start, req.end) = (begun, req.start);
            }
            Err(ClickHouseError::TooLarge { .. } | ClickHouseError::Timeout(_)) if may_read_on => {
                req.start = req.end - (req.end - req.start) / SHORTER;
            }
            read => return Ok(read?),
        }
        reads += 1;
    }
}

/// What an answer says of its range: since when it describes it, and whether that is all of the
/// range, which was asked for from `begun` on.
fn described_part(begun: DateTime<Utc>, req: &ScopedSignalRequest) -> Map<String, Value> {
    let since = req.start.to_rfc3339_opts(SecondsFormat::Millis, true);
    Map::from_iter([
        ("startTime".to_string(), json!(since)),
        ("isWholeRange".to_string(), json!(req.start <= begun)),
    ])
}

/// The settings of [`read_newest_part`]. ClickHouse counts the rows of a range before it reads
/// the first, so a range with more than `most_rows` is known to be too large at once.
fn settings_of_a_part(most_rows: Option<u64>) -> QuerySettings {
    let allowed = QueryGuardrailTier::Interactive.limits().max_rows_to_read;
    QuerySettings {
        max_execution_time_secs: Some(SECONDS_OF_A_READ),
        max_rows_to_read: most_rows.map(|most| most.min(allowed)),
        ..QuerySettings::interactive().with_bound_scan_memory(true)
    }
}

/// The spans of a request.
struct Spans<'a> {
    client: &'a ClickHouseClient,
    req: &'a ScopedSignalRequest,
}

impl Spans<'_> {
    fn select(&self, what: &str) -> Result<Statement, AnalyticsApiError> {
        self.select_of(&Statement::new(), what)
    }

    /// Reads `what` of the spans that `kept` keeps.
    fn select_of(&self, kept: &Statement, what: &str) -> Result<Statement, AnalyticsApiError> {
        let mut stmt = Statement::from_sql(format!("SELECT {what} FROM "));
        stmt.push_identifier(self.client.database());
        stmt.push_sql(".SpanItemV3");
        append_common_where(&mut stmt, SIG_TRACE, self.req, |filters| {
            filters.values.append(kept);
            append_trace_filters(filters, &self.req.body, self.req.hashed_addresses.as_ref())
        })?;
        Ok(stmt)
    }

    async fn read(&self, stmt: &Statement) -> Result<Vec<Value>, AnalyticsApiError> {
        let settings = QuerySettings::interactive().with_bound_scan_memory(true);
        let rows = self.client.query_statement_json_values(stmt, &settings);
        Ok(rows.await?)
    }

    /// How many requests each service had, how many of them failed, and how long its spans took.
    /// A request is a trace: whatever a service does for one is one request to it.
    fn by_service(&self) -> Result<Statement, AnalyticsApiError> {
        let mut stmt = self.select(&format!(
            "primaryEntityId, uniq(traceId) AS requests, \
             uniqIf(traceId, statusCode = {FAILED}) AS failures, quantilesIf(0.5, 0.95){DURATIONS}"
        ))?;
        stmt.push_sql(" GROUP BY primaryEntityId ORDER BY requests DESC, primaryEntityId");
        Ok(stmt)
    }

    /// The median, the 95th and the 99th percentile of all durations.
    async fn percentiles(&self) -> Result<[f64; 3], AnalyticsApiError> {
        let stmt = self.select(&format!("quantilesIf(0.5, 0.95, 0.99){DURATIONS}"))?;
        let rows = self.read(&stmt).await?;
        let took = rows.first().map(|row| &row["took"]);
        Ok([0, 1, 2].map(|at| json_to_f64(took.and_then(|took| took.get(at)))))
    }

    /// The traces of the first spans that `kept` keeps, in the order `by`.
    async fn first_traces(&self, kept: &str, by: &str) -> Result<Vec<String>, AnalyticsApiError> {
        let mut found: Vec<String> = Vec::new();
        // One trace may have all the spans that are looked at. The next look is past the traces
        // that are known, so that each finds one more at least.
        for _ in 0..LISTED_TRACES {
            let mut of_traces = Statement::from_sql(format!("{kept} AND traceId != ''"));
            if !found.is_empty() {
                of_traces.push_sql(" AND traceId NOT IN ");
                of_traces.push_text_array_param(&found, ParamOptions::plain());
            }
            let mut stmt = self.select_of(&of_traces, "traceId")?;
            stmt.push_sql(&format!(" ORDER BY {by}, spanId LIMIT {SPANS_LOOKED_AT}"));
            let spans = self.read(&stmt).await?;
            for trace in spans.iter().filter_map(|span| span["traceId"].as_str()) {
                if !found.iter().any(|known| known == trace) {
                    found.push(trace.to_string());
                }
            }
            if spans.len() < SPANS_LOOKED_AT || found.len() >= LISTED_TRACES {
                break;
            }
        }
        found.truncate(LONGEST_TRACES);
        Ok(found)
    }

    /// What a list says of each of `traces`. A trace is told by its root span: its name, when it
    /// began and how long it took. Where the root is not among the spans, the first of them names
    /// the trace, which took as long as its longest span at least.
    async fn describe(
        &self,
        traces: &[String],
    ) -> Result<HashMap<String, Value>, AnalyticsApiError> {
        if traces.is_empty() {
            return Ok(HashMap::new());
        }
        let told_by = "tuple(NOT isRootSpan, startTimeUnixNano, spanId)";
        let mut of_traces = Statement::from_sql(" AND traceId IN ");
        of_traces.push_text_array_param(traces, ParamOptions::plain());
        let what = format!(
            "traceId, argMin(ifNull(name, ''), {told_by}) AS toldName, \
             argMin(primaryEntityId, {told_by}) AS toldEntityId, \
             argMin(startTime, {told_by}) AS toldStart, \
             argMin(ifNull(statusCode, 0), {told_by}) AS toldStatus, \
             argMin(durationUnixNano, {told_by}) AS toldDuration, \
             max(durationUnixNano) AS longest, countIf(isRootSpan) AS roots, \
             countIf(statusCode = {FAILED}) AS failures"
        );
        let mut stmt = self.select_of(&of_traces, &what)?;
        stmt.push_sql(" GROUP BY traceId");
        let rows = self.read(&stmt).await?;
        Ok(rows
            .iter()
            .filter_map(|row| Some((row["traceId"].as_str()?.to_string(), told(row))))
            .collect())
    }

    /// The traces that failed last, and the slowest ones.
    async fn listed(&self) -> Result<(Vec<Value>, Vec<Value>), AnalyticsApiError> {
        let failed = format!(" AND statusCode = {FAILED}");
        let slowest = "durationUnixNano DESC";
        // A trace may have a span that goes on long after its root ended, a job that a request
        // left behind. Its root says how long the request took, so the longest roots are among
        // the slowest, and the longest spans are for the traces without a root.
        let (mut failed, mut longest, spans) = tokio::try_join!(
            self.first_traces(&failed, "startTime DESC"),
            self.first_traces(" AND isRootSpan = true", slowest),
            self.first_traces("", slowest),
        )?;
        failed.truncate(LISTED_TRACES);
        longest.extend(spans);
        longest.sort();
        longest.dedup();

        let traces: Vec<String> = failed.iter().chain(&longest).cloned().collect();
        let known = self.describe(&traces).await?;
        let of = |traces: &[String]| -> Vec<Value> {
            let known = traces.iter().filter_map(|trace| known.get(trace));
            known.cloned().collect()
        };
        let mut slowest = of(&longest);
        slowest.sort_by(|a, b| {
            let took = |trace: &Value| json_to_f64(trace.get("durationNano"));
            took(b).total_cmp(&took(a))
        });
        slowest.truncate(LISTED_TRACES);
        Ok((of(&failed), slowest))
    }
}

/// A row of [`Spans::describe`] as the answer has it.
fn told(row: &Value) -> Value {
    let has_root = json_to_u64(row.get("roots")) > 0;
    let has_failed = json_to_u64(row.get("failures")) > 0;
    let status = json_to_u64(row.get("toldStatus"));
    let duration = if has_root { "toldDuration" } else { "longest" };
    json!({
        "traceId": row["traceId"],
        "name": row["toldName"],
        "serviceId": row["toldEntityId"],
        "startTime": format_bucket_iso(row.get("toldStart")),
        "statusCode": if has_failed { FAILED } else { status },
        "durationNano": json_to_f64(row.get(duration)),
    })
}

pub(super) async fn traces_insights(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let client = &st.client;
    let mut req = prepare_signal_request(&st, &h, b, SIG_TRACE).await?;
    let begun = req.start;
    let settings = settings_of_a_part(Some(MOST_SPANS));
    let services = read_newest_part(client, &mut req, &settings, |req| {
        Spans { client, req }.by_service()
    })
    .await?;

    let spans = Spans { client, req: &req };
    let ([p50, p95, p99], (failed, slowest)) = if services.is_empty() {
        Default::default()
    } else {
        tokio::try_join!(spans.percentiles(), spans.listed())?
    };
    let services: Vec<Value> = services
        .iter()
        .map(|row| {
            let requests = json_to_u64(row.get("requests"));
            json!({
                "serviceId": row["primaryEntityId"],
                "requestCount": requests,
                "errorCount": json_to_u64(row.get("failures")).min(requests),
                "p50DurationNano": json_to_f64(row["took"].get(0)),
                "p95DurationNano": json_to_f64(row["took"].get(1)),
            })
        })
        .collect();
    let mut answer = described_part(begun, &req);
    answer.extend([
        ("services".to_string(), Value::Array(services)),
        ("p50DurationNano".to_string(), json!(p50)),
        ("p95DurationNano".to_string(), json!(p95)),
        ("p99DurationNano".to_string(), json!(p99)),
        ("recentErrors".to_string(), Value::Array(failed)),
        ("slowest".to_string(), Value::Array(slowest)),
    ]);
    Ok((StatusCode::OK, Json(Value::Object(answer))).into_response())
}

pub(super) async fn metrics_insights(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let client = &st.client;
    let mut req = prepare_signal_request(&st, &h, b, SIG_METRIC).await?;
    // The minutes know a metric's name and its resource. Any other filter is for the points.
    let mut of_each_point = Filters::default();
    append_row_filters(&mut of_each_point, SIG_METRIC, &req)?;
    let sig = if of_each_point.is_empty() {
        let minute = req.start.timestamp().div_euclid(SECONDS_PER_MINUTE);
        let its_start = DateTime::from_timestamp(minute * SECONDS_PER_MINUTE, 0);
        req.start = its_start.unwrap_or(req.start);
        METRICS_BY_MINUTE
    } else {
        SIG_METRIC
    };
    let begun = req.start;
    let rows = read_newest_part(client, &mut req, &settings_of_a_part(None), |req| {
        let mut stmt = Statement::from_sql(
            "SELECT primaryEntityId, arraySort(groupUniqArray(name)) AS names FROM ",
        );
        stmt.push_identifier(client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        append_common_where(&mut stmt, sig, req, |filters| {
            append_metric_filters(&mut filters.values, &req.body);
            filters.values.push_sql(" AND name != ''");
            Ok(())
        })?;
        stmt.push_sql(" GROUP BY primaryEntityId ORDER BY primaryEntityId");
        Ok(stmt)
    })
    .await?;
    let services: Vec<Value> = rows
        .iter()
        .map(|row| json!({ "serviceId": row["primaryEntityId"], "metricNames": row["names"] }))
        .collect();
    let mut answer = described_part(begun, &req);
    answer.insert("services".to_string(), Value::Array(services));
    Ok((StatusCode::OK, Json(Value::Object(answer))).into_response())
}
