//! Reads a project's logs from ClickHouse for LogQL (`LogQLClickhouseSource.ts`).
//!
//! Every read is the project's own, of the services its caller may read, so a query reaches
//! exactly the logs the Logs explorer would show the same caller.

use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseError, JsonRowStream, ParamOptions,
    QuerySettings, ReadLimit, SettingValue, Statement, TimeoutOverflowMode,
};
use serde_json::Value;

use super::labels::append_logql_matcher_sql;
use super::parser::{LogPipeline, RichLogSelector};
use super::pipeline::{LineFilterOp, RichLineFilter, RichLogStage};
use crate::promql_loki::PromEvalError;
use crate::scope::TelemetryServiceFilter;
use crate::AnalyticsApiState;

const NANOSECONDS_PER_SECOND: i128 = 1_000_000_000;

/// What is read of each log, where it is read whole.
pub(super) const LOG_COLUMNS: &str = "timeUnixNano, body, severityText, severityNumber, attributes";

/// How long one read may run.
const MAX_SECONDS: u32 = 30;

/// The most bytes one read answers: lines are read whole, and a few thousand very long ones would
/// otherwise fill the server's memory.
const MAX_ANSWER_BYTES: u64 = 64 * 1024 * 1024;

const ANSWER_TOO_LARGE: &str = "the logs this query reads are more than 64\u{a0}MB. Ask for \
     fewer lines (a lower limit), a shorter time range, or add label matchers or line filters.";

/// When the logs of a read were written, in nanoseconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogRange {
    /// From the first time up to the second, without it: a log query's range, as Loki reads it.
    Lines(i128, i128),
    /// After the first time, up to and with the second: the windows of a range aggregation.
    Windows(i128, i128),
}

impl LogRange {
    fn append_to(self, stmt: &mut Statement) {
        let (Self::Lines(start_ns, end_ns) | Self::Windows(start_ns, end_ns)) = self;
        // What the columns can hold: the years 1970 to 2262.
        let held = |ns: i128| ns.clamp(0, i128::from(i64::MAX) - NANOSECONDS_PER_SECOND);
        let (start_ns, end_ns) = (held(start_ns), held(end_ns));
        // The logs are sorted by `time`, which holds whole seconds.
        let second = |ns: i128| {
            let second = i64::try_from(ns / NANOSECONDS_PER_SECOND).unwrap_or_default();
            let at = DateTime::<Utc>::from_timestamp(second, 0);
            format_clickhouse_datetime64(at.unwrap_or_default())
        };
        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime64, second(start_ns));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(
            ChParamType::DateTime64,
            second(end_ns + NANOSECONDS_PER_SECOND),
        );
        let (after, until) = match self {
            Self::Lines(..) => (">=", "<"),
            Self::Windows(..) => (">", "<="),
        };
        for (comparison, ns) in [(after, start_ns), (until, end_ns)] {
            stmt.push_sql(&format!(" AND timeUnixNano {comparison} "));
            stmt.push_param(ChParamType::UInt64, ns.to_string());
        }
    }
}

/// Adds which logs are read: the project's, in `range`, that the matchers of `selector` keep, and
/// its line filters before any stage that rewrites the line.
fn append_where(
    stmt: &mut Statement,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &RichLogSelector,
    range: LogRange,
) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    range.append_to(stmt);
    // Logs past their retention stay on disk until they are merged away.
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(stmt, "primaryEntityId");
    for matcher in &selector.matchers {
        append_logql_matcher_sql(stmt, matcher);
    }
    append_rich_line_filters_sql(stmt, &selector.source_line_filters());
}

/// Appends source-evaluable line filters (including Loki 3 `or`-joined patterns) onto `stmt`.
fn append_rich_line_filters_sql(stmt: &mut Statement, filters: &[&RichLineFilter]) {
    for filter in filters {
        if filter.values.is_empty() {
            continue;
        }
        let is_negated = matches!(
            filter.op,
            LineFilterOp::NotContains | LineFilterOp::NotRegex
        );
        let (before, after) = match filter.op {
            LineFilterOp::Regex | LineFilterOp::NotRegex => ("match(coalesce(body, ''), ", ")"),
            LineFilterOp::Contains | LineFilterOp::NotContains => {
                ("position(coalesce(body, ''), ", ") > 0")
            }
        };
        stmt.push_sql(if is_negated { " AND NOT (" } else { " AND (" });
        for (place, pattern) in filter.values.iter().enumerate() {
            if place > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.push_sql(before);
            stmt.push_text_param(pattern, ParamOptions::plain());
            stmt.push_sql(after);
        }
        stmt.push_sql(")");
    }
}

/// Builds a parameterized ClickHouse `WHERE` filter over `LogItemV3` for a public `LogPipeline`,
/// of the logs from `start` up to `end`.
pub fn build_logql_where_sql(
    stmt: &mut Statement,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    pipeline: &LogPipeline,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    let selector = RichLogSelector {
        matchers: pipeline.matchers.clone(),
        stages: pipeline
            .line_filters
            .iter()
            .map(|filter| {
                RichLogStage::LineFilter(RichLineFilter {
                    op: filter.op,
                    values: vec![filter.pattern.clone()],
                })
            })
            .collect(),
    };
    let ns = |at: DateTime<Utc>| {
        i128::from(at.timestamp()) * NANOSECONDS_PER_SECOND
            + i128::from(at.timestamp_subsec_nanos())
    };
    let range = LogRange::Lines(ns(start), ns(end));
    append_where(stmt, project_id, service_filter, &selector, range);
}

/// Whose logs are read: a project's, of the services the caller may read.
#[derive(Debug, Clone, Copy)]
pub(super) struct LogSource<'a> {
    pub(super) state: &'a AnalyticsApiState,
    pub(super) project_id: &'a str,
    pub(super) service_filter: &'a TelemetryServiceFilter,
}

impl LogSource<'_> {
    /// Adds the table of logs, and which are read ([`append_where`]).
    pub(super) fn append_logs(
        &self,
        stmt: &mut Statement,
        selector: &RichLogSelector,
        range: LogRange,
    ) {
        stmt.push_identifier(self.state.client.database());
        stmt.push_sql(".LogItemV3");
        append_where(stmt, self.project_id, self.service_filter, selector, range);
    }

    /// The rows a statement answers.
    pub(super) async fn rows(&self, stmt: &Statement) -> Result<LogRows, PromEvalError> {
        let settings = QuerySettings {
            max_execution_time_secs: Some(MAX_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            bound_scan_memory: true,
            optimize_move_to_prewhere: Some(true),
            ..QuerySettings::default()
        }
        .with_additional("max_result_bytes", SettingValue::Int(MAX_ANSWER_BYTES))
        .with_additional(
            "result_overflow_mode",
            SettingValue::Str("throw".to_string()),
        );
        let client = &self.state.client;
        let rows = client.stream_statement_json_rows(stmt, &settings).await;
        rows.map(LogRows).map_err(refusal_of)
    }
}

/// The rows of an answer as ClickHouse sends them: each is worked into the result as it comes, so
/// a long answer is never held whole.
pub(super) struct LogRows(JsonRowStream);

impl LogRows {
    /// The next row, or `None` once every one of them was read. An answer that is not whole ends
    /// in an error that says how to ask for less.
    pub(super) async fn next(&mut self) -> Result<Option<Value>, PromEvalError> {
        self.0.next_row().await.map_err(refusal_of)
    }
}

fn refusal_of(error: ClickHouseError) -> PromEvalError {
    match error {
        ClickHouseError::TooLarge {
            limit: ReadLimit::Answer,
            ..
        } => PromEvalError::Execution(ANSWER_TOO_LARGE.to_string()),
        other => other.into(),
    }
}
