//! A service's requests and exceptions in a window of time, read alike by the canary release gate
//! (`CanaryEvaluationService.ts`) and by the workflow step "Verify Production Health"
//! (`DefaultProductionHealthReader`).

use crate::slo_feed::js_round;
use chrono::{DateTime, Utc};
use ou_config::js::{parse_float, value_to_string};
use ou_db_ch::statement::ParamOptions;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseError, QuerySettings, Statement,
    TimeoutOverflowMode,
};
use ou_wire::ExceptionCode;
use serde_json::Value;
use uuid::Uuid;

/// How long each read may take (`CANARY_QUERY_TIME_LIMIT_SECONDS`).
const READ_TIME_LIMIT_SECONDS: u32 = 30;
/// The status code of a span that failed (OTel's `STATUS_CODE_ERROR`).
const FAILED_SPAN_STATUS: i32 = 2;

/// What is said while the telemetry database does not answer (`CLICKHOUSE_AWAY_MESSAGE`), and
/// after how many seconds to ask again.
const TELEMETRY_AWAY: &str =
    "Telemetry storage is not answering right now. Try again in a few seconds.";
const TELEMETRY_AWAY_RETRY_SECONDS: f64 = 10.0;

/// A service, and the window its telemetry is read of: from `start` to just before `end`.
#[derive(Debug, Clone)]
pub(crate) struct ServiceWindow {
    pub(crate) project_id: Uuid,
    /// The service's own id, as its telemetry names it.
    pub(crate) service_id: Uuid,
    pub(crate) start: DateTime<Utc>,
    pub(crate) end: DateTime<Utc>,
}

impl ServiceWindow {
    /// The table, and which of its rows are the service's and in the window: of the metric
    /// `metric` alone when it names one.
    pub(crate) fn push_rows(
        &self,
        statement: &mut Statement,
        (database, table): (&str, &str),
        time: &str,
        metric: Option<&str>,
    ) {
        statement.push_sql(" FROM ");
        statement.push_identifier(database);
        statement.push_sql(".");
        statement.push_identifier(table);
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ChParamType::String, self.project_id.to_string());
        statement.push_sql(" AND primaryEntityId = ");
        statement.push_param(ChParamType::String, self.service_id.to_string());
        if let Some(metric) = metric {
            statement.push_sql(" AND name = ");
            statement.push_text_param(metric, ParamOptions::plain());
        }
        statement.push_sql(&format!(" AND {time} >= "));
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(self.start),
        );
        statement.push_sql(&format!(" AND {time} < "));
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(self.end),
        );
    }
}

/// How many requests there were, how many of them failed, and their latency in milliseconds.
pub(crate) fn push_request_figures(statement: &mut Statement) {
    statement.push_sql("count() AS spanCount, countIf(statusCode = ");
    statement.push_param(ChParamType::Int32, FAILED_SPAN_STATUS.to_string());
    statement.push_sql(
        ") AS errorSpanCount, \
         quantile(0.50)(toFloat64(durationUnixNano) / 1000000.0) AS p50Ms, \
         quantile(0.95)(toFloat64(durationUnixNano) / 1000000.0) AS p95Ms, \
         quantile(0.99)(toFloat64(durationUnixNano) / 1000000.0) AS p99Ms",
    );
}

/// How each of the reads runs: one that takes too long is an error, never part of an answer.
pub(crate) fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(READ_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
}

/// A number of a row, which a database writes as a text when it is a large integer or a decimal
/// (`toFiniteNumberOrNull`).
pub(crate) fn number(value: Option<&Value>) -> Option<f64> {
    let value = value.filter(|value| !value.is_null())?;
    value
        .as_f64()
        .or_else(|| Some(parse_float(&value_to_string(value))))
        .filter(|number| number.is_finite())
}

/// A count of a row: whole, and never below 0 (`toNonNegativeCount`).
pub(crate) fn count(value: Option<&Value>) -> f64 {
    number(value)
        .filter(|number| *number > 0.0)
        .map_or(0.0, js_round)
}

/// Why telemetry could not be read, for whoever asked.
pub(crate) struct Unread {
    pub(crate) code: ExceptionCode,
    pub(crate) message: String,
    /// After how many seconds to ask again.
    pub(crate) retry_after: Option<f64>,
}

impl Unread {
    /// What to say of `error` (`ClickhouseReadResult.toReadError`): that the read was stopped at
    /// its time limit, or that the database does not answer. None for anything else, which the
    /// server cannot explain.
    pub(crate) fn of(error: &ClickHouseError) -> Option<Self> {
        if error.is_timeout() {
            Some(Self {
                code: ExceptionCode::QueryTimeoutException,
                message: format!("This query took longer than {READ_TIME_LIMIT_SECONDS} seconds and was stopped before it finished. Try a shorter time range or more specific filters."),
                retry_after: None,
            })
        } else if is_away(error) {
            Some(Self {
                code: ExceptionCode::ServiceUnavailableException,
                message: TELEMETRY_AWAY.to_string(),
                retry_after: Some(TELEMETRY_AWAY_RETRY_SECONDS),
            })
        } else {
            None
        }
    }
}

/// Whether ClickHouse did not answer at all (`isClickhouseAway`). An error it answered with starts
/// with its status.
fn is_away(error: &ClickHouseError) -> bool {
    matches!(error, ClickHouseError::Http(said) if !said.starts_with("HTTP "))
}
