//! Reads a project's logs from ClickHouse for LogQL (`LogQLClickhouseSource.ts`).
//!
//! Every read is the project's own, of the services its caller may read, so a query reaches
//! exactly the logs the Logs explorer would show the same caller.

use std::borrow::Cow;

use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, pattern_for_clickhouse, ChParamType, ClickHouseError,
    JsonRowStream, ParamOptions, QuerySettings, ReadLimit, SettingValue, Statement,
    TimeoutOverflowMode,
};
use serde_json::Value;
use tokio::sync::mpsc;

use super::labels::append_logql_matcher_sql;
use super::parser::RichLogSelector;
use super::pipeline::{LineFilterOp, RichLineFilter};
use crate::promql_loki::promql_eval::{work_out, WorkTime};
use crate::promql_loki::PromEvalError;
use crate::scope::TelemetryServiceFilter;
use crate::AnalyticsApiState;

const NANOSECONDS_PER_SECOND: i128 = 1_000_000_000;

/// What is read of each log, where it is read whole.
pub(super) const LOG_COLUMNS: &str = "timeUnixNano, body, severityText, severityNumber, attributes";

/// How long one read may run.
const MAX_SECONDS: u32 = 30;

/// How many rows are handed over at once to the thread that works on them.
const ROWS_AT_ONCE: usize = 100;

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
    for matcher in &selector.stream.matchers {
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
        stmt.push_sql(if is_negated { " AND NOT (" } else { " AND (" });
        for (place, value) in filter.values.iter().enumerate() {
            let (before, value, after) = match filter.op {
                LineFilterOp::Regex | LineFilterOp::NotRegex => (
                    "match(coalesce(body, ''), ",
                    pattern_for_clickhouse(value),
                    ")",
                ),
                LineFilterOp::Contains | LineFilterOp::NotContains => (
                    "position(coalesce(body, ''), ",
                    Cow::Borrowed(value.as_str()),
                    ") > 0",
                ),
            };
            if place > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.push_sql(before);
            stmt.push_text_param(&value, ParamOptions::plain());
            stmt.push_sql(after);
        }
        stmt.push_sql(")");
    }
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

    /// What `work` makes of the rows a statement answers. Working on them may take seconds, so it
    /// is done on a thread that serves no other requests, as ClickHouse sends them: a long answer
    /// is never held whole. One that is not whole ends in an error that says how to ask for less.
    pub(super) async fn work_through<T: Send + 'static>(
        &self,
        stmt: &Statement,
        work: impl FnOnce(&mut LogRows<'_>) -> Result<T, PromEvalError> + Send + 'static,
    ) -> Result<T, PromEvalError> {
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
        let answer = client.stream_statement_json_rows(stmt, &settings).await;
        let mut answer = answer.map_err(refusal_of)?;
        // No thread waits for a read that has not found anything yet.
        let mut rows = next_rows(&mut answer).await;

        let (sender, more) = mpsc::channel(1);
        let sent = async move {
            loop {
                let is_last = rows.last().is_none_or(Result::is_err);
                if sender.send(rows).await.is_err() || is_last {
                    break;
                }
                rows = next_rows(&mut answer).await;
            }
        };
        let worked = work_out(move |time| {
            let rows = Vec::new().into_iter();
            work(&mut LogRows { rows, more, time })
        });
        tokio::pin!(worked);
        tokio::select! {
            // It may have all it needs before the last row.
            worked = &mut worked => worked,
            () = sent => worked.await,
        }
    }
}

/// A row, or why no more of them come.
type ReadRow = Result<Value, PromEvalError>;

/// The next rows of an answer, none after the last.
async fn next_rows(answer: &mut JsonRowStream) -> Vec<ReadRow> {
    let mut rows = Vec::with_capacity(ROWS_AT_ONCE);
    while rows.len() < ROWS_AT_ONCE {
        let Some(row) = answer.next_row().await.transpose() else {
            break;
        };
        let is_last = row.is_err();
        rows.push(row.map_err(refusal_of));
        if is_last {
            break;
        }
    }
    rows
}

/// The rows of an answer, on the thread that works on them.
pub(super) struct LogRows<'a> {
    rows: std::vec::IntoIter<ReadRow>,
    more: mpsc::Receiver<Vec<ReadRow>>,
    time: &'a WorkTime,
}

impl LogRows<'_> {
    /// The next row, or `None` once every one of them was read.
    pub(super) fn next(&mut self) -> Result<Option<Value>, PromEvalError> {
        self.time.check()?;
        if self.rows.len() == 0 {
            self.rows = self.more.blocking_recv().unwrap_or_default().into_iter();
        }
        self.rows.next().transpose()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::loki::parser::{parse_logql_ast, LogQLAst};

    /// What `query` asks of the logs of a project, from the second `1` up to the second `2`.
    fn asked(query: &str) -> Result<Statement, String> {
        let LogQLAst::Logs(selector) = parse_logql_ast(query)? else {
            return Err(format!("not a log query: {query}"));
        };
        let mut stmt = Statement::from_sql("SELECT * FROM oneuptime.LogItemV3");
        let range = LogRange::Lines(NANOSECONDS_PER_SECOND, 2 * NANOSECONDS_PER_SECOND);
        let services = TelemetryServiceFilter::default();
        append_where(&mut stmt, "project-1", &services, &selector, range);
        Ok(stmt)
    }

    #[test]
    fn a_log_querys_labels_and_line_filters_are_asked_of_clickhouse() -> Result<(), String> {
        let asked_all = asked(
            r#"{detected_level="error", service!="health", host=~"web-.*", env!~"dev"} |= "timeout" != "retry" |~ "err[0-9]+" !~ "ignore""#,
        )?;
        for part in [
            "WHERE projectId = ",
            "lowerUTF8(coalesce(severityText",
            " AND (position(coalesce(body, ''), ",
            " AND NOT (position(coalesce(body, ''), ",
            " AND (match(coalesce(body, ''), ",
            " AND NOT (match(coalesce(body, ''), ",
        ] {
            assert!(asked_all.sql.contains(part), "{part}: {}", asked_all.sql);
        }

        for query in [
            r#"{detected_level!="debug", service="api"}"#,
            r#"{detected_level=~"err|warn"}"#,
            r#"{detected_level!~"info|debug", service="api"}"#,
        ] {
            let asked = asked(query)?;
            assert!(asked.sql.contains("severityText"), "{query}: {}", asked.sql);
            assert!(
                !asked.sql.contains("coalesce(body"),
                "{query}: {}",
                asked.sql
            );
        }
        Ok(())
    }
}
