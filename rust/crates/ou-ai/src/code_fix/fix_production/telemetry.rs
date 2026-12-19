//! What the production checks read of a service's spans, logs and exceptions (Node's
//! `FixProductionTelemetry`, the parts the exception check reads): whether its telemetry names
//! a deployed version, a failing operation's spans, and how many of its exceptions carry a
//! stack trace - over a window, and in one version when asked.
//!
//! Read as OneUptime itself, every read held to its project and to a time limit it stops at
//! with an error (never `break`, whose answer is partial and looks whole): a check that could
//! not read is checked again next time, never decided on half a picture.

use chrono::{DateTime, Utc};
use ou_db_ch::statement::{ChParamType, ParamOptions, Statement};
use ou_db_ch::{ClickHouseClient, QuerySettings, TimeoutOverflowMode};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::log_verdict::LogMeasure;
use super::metric_verdict::MetricMeasure;
use super::telemetry_verdict::{
    TelemetryArrival, TelemetryArrivalKind, TelemetryFixSignal, TelemetrySignalCounts,
};

use super::performance_verdict::PerformanceMeasure;
use super::verdict::{MissingStackTraceMeasure, OperationFailureMeasure};
use crate::insight_scan::log_insight::{
    LOG_INSIGHT_ERROR_SEVERITIES, LOG_INSIGHT_FAILED_SAMPLE_SIZE, LOG_INSIGHT_NOISY_PATTERN_ROWS,
    LOG_INSIGHT_NOISY_SAMPLE_SIZE,
};
use crate::insight_scan::log_pattern::push_pattern_expression;
use crate::insight_scan::logs::sanitize_pattern;
use crate::insight_scan::metric_insight::{METRIC_NAME_ID_PATTERN, METRIC_NAME_ID_PLACEHOLDER};

/// The resource attribute a service's telemetry names its version in
/// (`SERVICE_VERSION_ATTRIBUTE`).
pub const SERVICE_VERSION_ATTRIBUTE: &str = "resource.service.version";

/// How long one read may run, in seconds (`FIX_TELEMETRY_READ_SECONDS`).
pub const FIX_TELEMETRY_READ_SECONDS: u32 = 30;

/// The rows of the services themselves (`primaryEntityTypeIsService`): a host's, a cluster's
/// or a monitor's keep theirs under the same column.
pub(crate) const SERVICES_ONLY: &str =
    " AND (assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry') AND isNotNull(primaryEntityType))";

/// One stretch of a service's - or, without one, a project's - telemetry (`FixTelemetryWindow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixTelemetryWindow {
    pub project_id: Uuid,
    /// None reads the whole project.
    pub service_id: Option<Uuid>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    /// Only telemetry that names this version ([`SERVICE_VERSION_ATTRIBUTE`]).
    pub version: Option<String>,
}

/// A telemetry table: its name and the column its rows are timed by.
#[derive(Debug, Clone, Copy)]
struct TelemetryTable {
    name: &'static str,
    time_column: &'static str,
}

/// A failed span's status (`SpanStatus.Error`).
const SPAN_STATUS_ERROR: i32 = 2;

/// The most traces one count of their logs names (`TRACE_LOG_COUNT_MAX_TRACES`).
const TRACE_LOG_COUNT_MAX_TRACES: usize = 100;

/// The most texts one search reads back (`MAX_TEXTS_READ`).
const MAX_TEXTS_READ: u64 = 500;

const SPAN_TABLE: TelemetryTable = TelemetryTable {
    name: "SpanItemV3",
    time_column: "startTime",
};

const LOG_TABLE: TelemetryTable = TelemetryTable {
    name: "LogItemV3",
    time_column: "time",
};

const METRIC_TABLE: TelemetryTable = TelemetryTable {
    name: "MetricItemV3",
    time_column: "time",
};

/// A time as ClickHouse reads a `DateTime64(9)` parameter.
pub(crate) fn clickhouse_time(at: DateTime<Utc>) -> String {
    ou_db_ch::format_clickhouse_datetime64(at)
}

/// ` AND primaryEntityId IN (...)` (`TelemetryReadScope.appendServiceFilter`).
pub(crate) fn push_services(statement: &mut Statement, service_ids: &[Uuid]) {
    if service_ids.is_empty() {
        return;
    }
    statement.push_sql(" AND primaryEntityId IN (");
    for (index, id) in service_ids.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_param(ChParamType::String, id.to_string());
    }
    statement.push_sql(")");
}

/// Only the rows that name `version` ([`SERVICE_VERSION_ATTRIBUTE`]), as an attribute filter
/// reads one (`appendAttributeFilters`).
pub(crate) fn push_version(statement: &mut Statement, version: &str) -> Result<(), String> {
    let attributes: Map<String, Value> = Map::from_iter([(
        SERVICE_VERSION_ATTRIBUTE.to_string(),
        Value::String(version.to_string()),
    )]);
    // The key is this module's own.
    ou_db_ch::append_attribute_filters(statement, &attributes, |_| Ok(()))
        .map_err(|error| error.to_string())
}

/// A number ClickHouse wrote, as a number or as text.
pub(crate) fn number(row: &Value, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
    .max(0.0)
}

/// A count ClickHouse wrote.
pub(crate) fn count(row: &Value, key: &str) -> u64 {
    number(row, key) as u64
}

/// The settings every read here runs with: [`FIX_TELEMETRY_READ_SECONDS`], stopping with an
/// error, its scan's memory bounded (`settings`).
pub(crate) fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(FIX_TELEMETRY_READ_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
}

/// What the checks read of a service's telemetry, on ClickHouse.
#[derive(Clone)]
pub struct FixProductionTelemetry {
    clickhouse: ClickHouseClient,
}

/// Nothing of the store is printed.
impl std::fmt::Debug for FixProductionTelemetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixProductionTelemetry")
            .finish_non_exhaustive()
    }
}

impl FixProductionTelemetry {
    /// Reads on `clickhouse`.
    pub fn new(clickhouse: ClickHouseClient) -> Self {
        Self { clickhouse }
    }

    async fn rows(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_rows::<Value>(statement, &read_settings())
            .await
            .map_err(|error| error.to_string())
    }

    /// The project, the window, the service and the version (`appendWindow`).
    fn push_window(
        statement: &mut Statement,
        table: TelemetryTable,
        window: &FixTelemetryWindow,
    ) -> Result<(), String> {
        statement
            .push_sql(" WHERE projectId = ")
            .push_param(ChParamType::String, window.project_id.to_string())
            .push_sql(&format!(" AND {} >= ", table.time_column))
            .push_param(ChParamType::DateTime64, clickhouse_time(window.from))
            .push_sql(&format!(" AND {} <= ", table.time_column))
            .push_param(ChParamType::DateTime64, clickhouse_time(window.to))
            .push_sql(" AND retentionDate >= now()");
        if let Some(service_id) = window.service_id {
            push_services(statement, &[service_id]);
        }
        if let Some(version) = window.version.as_deref() {
            push_version(statement, version)?;
        }
        Ok(())
    }

    /// The rows of `table` in the window (`buildCountStatement`).
    fn count_statement(
        table: TelemetryTable,
        window: &FixTelemetryWindow,
    ) -> Result<Statement, String> {
        let mut statement =
            Statement::from_sql(format!("SELECT count() AS cnt FROM {}", table.name));
        Self::push_window(&mut statement, table, window)?;
        Ok(statement)
    }

    /// Where the texts of `kind` arrive, and the statement that reads which of `texts` did
    /// (`buildTextsStatement`): an attribute's key by the table's `attributeKeys` - what its
    /// index answers, so granules without one are skipped - a span's name or a log's body by
    /// the column itself.
    fn texts_statement(
        kind: TelemetryArrivalKind,
        window: &FixTelemetryWindow,
        texts: &[String],
    ) -> Result<Statement, String> {
        let table = match kind {
            TelemetryArrivalKind::SpanName | TelemetryArrivalKind::SpanAttribute => SPAN_TABLE,
            TelemetryArrivalKind::LogAttribute | TelemetryArrivalKind::LogBody => LOG_TABLE,
        };
        let listed = ou_db_ch::to_array_text(texts);
        let mut statement = match kind {
            TelemetryArrivalKind::SpanAttribute | TelemetryArrivalKind::LogAttribute => {
                let mut statement =
                    Statement::from_sql("SELECT arrayJoin(arrayIntersect(attributeKeys, ");
                statement
                    .push_param(ChParamType::ArrayString, listed.clone())
                    .push_sql(&format!(")) AS text FROM {}", table.name));
                Self::push_window(&mut statement, table, window)?;
                statement
                    .push_sql(" AND hasAny(attributeKeys, ")
                    .push_param(ChParamType::ArrayString, listed)
                    .push_sql(")");
                statement
            }
            TelemetryArrivalKind::SpanName | TelemetryArrivalKind::LogBody => {
                let column = if kind == TelemetryArrivalKind::SpanName {
                    "name"
                } else {
                    "body"
                };
                let mut statement =
                    Statement::from_sql(format!("SELECT {column} AS text FROM {}", table.name));
                Self::push_window(&mut statement, table, window)?;
                statement
                    .push_sql(&format!(" AND {column} IN "))
                    .push_param(ChParamType::ArrayString, listed);
                statement
            }
        };
        statement
            .push_sql(" GROUP BY text LIMIT ")
            .push_param(ChParamType::UInt64, MAX_TEXTS_READ.to_string());
        Ok(statement)
    }

    /// The Error and Fatal logs of the window - those holding `search_text`, else those of
    /// `pattern`, else all of them (`measureErrorLogs`).
    pub async fn measure_error_logs(
        &self,
        window: &FixTelemetryWindow,
        search_text: Option<&str>,
        pattern: Option<&str>,
    ) -> Result<LogMeasure, String> {
        let mut statement =
            Statement::from_sql(format!("SELECT count() AS cnt FROM {}", LOG_TABLE.name));
        Self::push_window(&mut statement, LOG_TABLE, window)?;
        statement.push_sql(" AND severityText IN (");
        for (index, severity) in LOG_INSIGHT_ERROR_SEVERITIES.iter().enumerate() {
            if index > 0 {
                statement.push_sql(", ");
            }
            statement.push_param(ChParamType::String, *severity);
        }
        statement.push_sql(")");
        if let Some(text) = search_text.filter(|text| !text.is_empty()) {
            statement
                .push_sql(" AND position(ifNull(body, ''), ")
                .push_text_param(text, ParamOptions::plain())
                .push_sql(") > 0");
        } else if let Some(pattern) = pattern.filter(|pattern| !pattern.is_empty()) {
            statement.push_sql(" AND ");
            push_pattern_expression(&mut statement);
            statement
                .push_sql(" = ")
                .push_text_param(pattern, ParamOptions::plain());
        }
        let rows = self.rows(&statement).await?;
        let matched = rows.first().map_or(0, |row| count(row, "cnt")) as f64;
        Ok(LogMeasure {
            matched_count: matched,
            total_count: matched,
        })
    }

    /// A noisy log's lines and all of the service's in the window (`measureNoisyLog`): in one
    /// scan when its search text is known - which a version narrows - else over a sample of the
    /// service's lines grouped by their message.
    pub async fn measure_noisy_log(
        &self,
        window: &FixTelemetryWindow,
        service_id: Uuid,
        search_text: Option<&str>,
        pattern: Option<&str>,
    ) -> Result<LogMeasure, String> {
        if let Some(text) = search_text.filter(|text| !text.is_empty()) {
            let mut statement = Statement::from_sql(
                "SELECT count() AS totalCnt, countIf(position(ifNull(body, ''), ",
            );
            statement
                .push_text_param(text, ParamOptions::plain())
                .push_sql(&format!(") > 0) AS matchedCnt FROM {}", LOG_TABLE.name));
            Self::push_window(&mut statement, LOG_TABLE, window)?;
            let rows = self.rows(&statement).await?;
            let row = rows.first();
            return Ok(LogMeasure {
                matched_count: row.map_or(0.0, |row| number(row, "matchedCnt")),
                total_count: row.map_or(0.0, |row| number(row, "totalCnt")),
            });
        }
        // `getServiceLogPatterns`, over a sample of the service's lines.
        let mut statement =
            Statement::from_sql("SELECT pattern, cnt, sum(cnt) OVER () AS sampled FROM (SELECT ");
        push_pattern_expression(&mut statement);
        statement
            .push_sql(&format!(
                " AS pattern, count() AS cnt FROM (SELECT body, time FROM {} WHERE projectId = ",
                LOG_TABLE.name
            ))
            .push_param(ChParamType::String, window.project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.from))
            .push_sql(" AND time < ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.to))
            .push_sql(" AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id.to_string())
            .push_sql(" AND retentionDate >= now() AND notEmpty(trimBoth(ifNull(body, ''))) LIMIT ")
            .push_param(
                ChParamType::UInt64,
                LOG_INSIGHT_NOISY_SAMPLE_SIZE.to_string(),
            )
            .push_sql(
                ") GROUP BY pattern) WHERE pattern != '' ORDER BY cnt DESC, pattern ASC LIMIT ",
            )
            .push_param(
                ChParamType::UInt64,
                LOG_INSIGHT_NOISY_PATTERN_ROWS.max(50).to_string(),
            );
        let rows = self.rows(&statement).await?;
        let sampled = rows
            .iter()
            .map(|row| number(row, "sampled"))
            .fold(0.0, f64::max);
        let matched = match pattern.filter(|pattern| !pattern.is_empty()) {
            Some(pattern) => rows
                .iter()
                .filter(|row| {
                    row.get("pattern")
                        .and_then(Value::as_str)
                        .is_some_and(|found| sanitize_pattern(found) == pattern)
                })
                .map(|row| number(row, "cnt"))
                .sum(),
            None => 0.0,
        };
        Ok(LogMeasure {
            matched_count: matched,
            total_count: sampled,
        })
    }

    /// The service's logs in the window, and those carrying a trace ID
    /// (`measureLogTraceContext`).
    pub async fn measure_log_trace_context(
        &self,
        window: &FixTelemetryWindow,
    ) -> Result<LogMeasure, String> {
        let mut statement = Statement::from_sql(format!(
            "SELECT count() AS totalCnt, countIf(ifNull(traceId, '') != '') AS tracedCnt FROM {}",
            LOG_TABLE.name
        ));
        Self::push_window(&mut statement, LOG_TABLE, window)?;
        let rows = self.rows(&statement).await?;
        let row = rows.first();
        Ok(LogMeasure {
            matched_count: row.map_or(0.0, |row| number(row, "tracedCnt")),
            total_count: row.map_or(0.0, |row| number(row, "totalCnt")),
        })
    }

    /// A sample of the operation's failed requests (the traces of its failed spans), and how
    /// many of them carry a log line of the service (`measureSilentFailures`).
    pub async fn measure_silent_failures(
        &self,
        window: &FixTelemetryWindow,
        service_id: Uuid,
        operation_name: &str,
    ) -> Result<LogMeasure, String> {
        let mut statement =
            Statement::from_sql(format!("SELECT DISTINCT traceId FROM {}", SPAN_TABLE.name));
        Self::push_window(&mut statement, SPAN_TABLE, window)?;
        statement
            .push_sql(" AND name = ")
            .push_text_param(operation_name, ParamOptions::plain())
            .push_sql(" AND statusCode = ")
            .push_param(ChParamType::Int32, SPAN_STATUS_ERROR.to_string())
            .push_sql(" AND ifNull(traceId, '') != '' LIMIT ")
            .push_param(
                ChParamType::UInt64,
                LOG_INSIGHT_FAILED_SAMPLE_SIZE.to_string(),
            );
        let trace_ids: Vec<String> = self
            .rows(&statement)
            .await?
            .iter()
            .filter_map(|row| row.get("traceId").and_then(Value::as_str))
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .collect();
        if trace_ids.is_empty() {
            return Ok(LogMeasure::default());
        }
        // `getServiceLogCountsByTrace`: the lines the service logged in each trace.
        let mut ids: Vec<&str> = Vec::new();
        for id in &trace_ids {
            if !ids.contains(&id.as_str()) {
                ids.push(id);
            }
        }
        ids.truncate(TRACE_LOG_COUNT_MAX_TRACES);
        let mut counts = Statement::from_sql(format!(
            "SELECT traceId, count() AS cnt FROM {} WHERE projectId = ",
            LOG_TABLE.name
        ));
        counts
            .push_param(ChParamType::String, window.project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.from))
            .push_sql(" AND time < ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.to))
            .push_sql(" AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id.to_string())
            .push_sql(" AND traceId IN (");
        for (index, id) in ids.iter().enumerate() {
            if index > 0 {
                counts.push_sql(", ");
            }
            counts.push_text_param(id, ParamOptions::plain());
        }
        counts.push_sql(") AND retentionDate >= now() GROUP BY traceId");
        let logged: Vec<String> = self
            .rows(&counts)
            .await?
            .iter()
            .filter(|row| number(row, "cnt") > 0.0)
            .filter_map(|row| row.get("traceId").and_then(Value::as_str))
            .map(|id| id.trim().to_lowercase())
            .collect();
        let matched = trace_ids
            .iter()
            .filter(|id| logged.contains(&id.to_lowercase()))
            .count();
        Ok(LogMeasure {
            matched_count: matched as f64,
            total_count: trace_ids.len() as f64,
        })
    }

    /// The distinct metric names of the service matching an id-collapsed name pattern, and all
    /// the service's metric data points, in the window (`measureExplodedMetricNames`).
    pub async fn measure_exploded_metric_names(
        &self,
        window: &FixTelemetryWindow,
        name_pattern: &str,
    ) -> Result<MetricMeasure, String> {
        let mut statement = Statement::from_sql(
            "SELECT count() AS totalPoints, uniqExactIf(name, replaceRegexpAll(lowerUTF8(name), ",
        );
        statement
            .push_text_param(METRIC_NAME_ID_PATTERN, ParamOptions::plain())
            .push_sql(", ")
            .push_text_param(METRIC_NAME_ID_PLACEHOLDER, ParamOptions::plain())
            .push_sql(") = ")
            .push_text_param(&name_pattern.to_lowercase(), ParamOptions::plain())
            .push_sql(&format!(") AS matchingNames FROM {}", METRIC_TABLE.name));
        Self::push_window(&mut statement, METRIC_TABLE, window)?;
        let rows = self.rows(&statement).await?;
        let row = rows.first();
        Ok(MetricMeasure::of(
            row.map_or(0.0, |row| number(row, "matchingNames")),
            row.map_or(0.0, |row| number(row, "totalPoints")),
        ))
    }

    /// The metric data points the service sent in the window - of names starting with one of
    /// `name_prefixes`, when any (`measureServiceMetrics`).
    pub async fn measure_service_metrics(
        &self,
        window: &FixTelemetryWindow,
        name_prefixes: &[String],
    ) -> Result<f64, String> {
        let mut statement =
            Statement::from_sql(format!("SELECT count() AS cnt FROM {}", METRIC_TABLE.name));
        Self::push_window(&mut statement, METRIC_TABLE, window)?;
        if !name_prefixes.is_empty() {
            statement.push_sql(" AND (");
            for (index, prefix) in name_prefixes.iter().enumerate() {
                if index > 0 {
                    statement.push_sql(" OR ");
                }
                statement
                    .push_sql("startsWith(lowerUTF8(name), ")
                    .push_text_param(&prefix.to_lowercase(), ParamOptions::plain())
                    .push_sql(")");
            }
            statement.push_sql(")");
        }
        let rows = self.rows(&statement).await?;
        Ok(rows.first().map_or(0.0, |row| number(row, "cnt")))
    }

    /// A metric's mean value and samples in the window (`measureMetricMean`).
    pub async fn measure_metric_mean(
        &self,
        window: &FixTelemetryWindow,
        metric_name: &str,
    ) -> Result<MetricMeasure, String> {
        let mut statement = Statement::from_sql(format!(
            "SELECT avg(value) AS meanVal, count() AS cnt FROM {}",
            METRIC_TABLE.name
        ));
        Self::push_window(&mut statement, METRIC_TABLE, window)?;
        statement
            .push_sql(" AND name = ")
            .push_text_param(metric_name, ParamOptions::plain())
            .push_sql(" AND value IS NOT NULL");
        let rows = self.rows(&statement).await?;
        let row = rows.first();
        Ok(MetricMeasure::of(
            row.map_or(0.0, |row| number(row, "meanVal")),
            row.map_or(0.0, |row| number(row, "cnt")),
        ))
    }

    /// The spans and logs sent in the window - only the signals asked for (`countSignals`).
    pub async fn count_signals(
        &self,
        window: &FixTelemetryWindow,
        signals: &[TelemetryFixSignal],
    ) -> Result<TelemetrySignalCounts, String> {
        let read = |table: TelemetryTable, signal: TelemetryFixSignal| async move {
            if !signals.contains(&signal) {
                return Ok(0);
            }
            let rows = self.rows(&Self::count_statement(table, window)?).await?;
            Ok::<u64, String>(rows.first().map_or(0, |row| count(row, "cnt")))
        };
        let (spans, logs) = tokio::join!(
            read(SPAN_TABLE, TelemetryFixSignal::Spans),
            read(LOG_TABLE, TelemetryFixSignal::Logs),
        );
        Ok(TelemetrySignalCounts {
            spans: spans?,
            logs: logs?,
        })
    }

    /// Which of `texts` arrived in the window, as what (`findTexts`): in the fix's own order,
    /// so a summary names what it added first, each once.
    pub async fn find_texts(
        &self,
        window: &FixTelemetryWindow,
        kinds: &[TelemetryArrivalKind],
        texts: &[String],
    ) -> Result<Vec<TelemetryArrival>, String> {
        if texts.is_empty() || kinds.is_empty() {
            return Ok(Vec::new());
        }
        let found: Vec<Vec<String>> =
            futures::future::try_join_all(kinds.iter().map(|kind| async move {
                let rows = self
                    .rows(&Self::texts_statement(*kind, window, texts)?)
                    .await?;
                Ok::<Vec<String>, String>(
                    rows.iter()
                        .filter_map(|row| row.get("text").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect(),
                )
            }))
            .await?;
        let mut arrivals: Vec<TelemetryArrival> = Vec::new();
        for text in texts {
            for (index, kind) in kinds.iter().enumerate() {
                if !arrivals.iter().any(|arrival| &arrival.text == text)
                    && found[index].contains(text)
                {
                    arrivals.push(TelemetryArrival {
                        text: text.clone(),
                        kind: *kind,
                    });
                }
            }
        }
        Ok(arrivals)
    }

    /// One row is enough to know the version is reported (`buildExistsStatement`).
    fn exists_statement(
        table: TelemetryTable,
        window: &FixTelemetryWindow,
    ) -> Result<Statement, String> {
        let mut statement = Statement::from_sql(format!(
            "SELECT count() AS cnt FROM (SELECT 1 FROM {}",
            table.name
        ));
        Self::push_window(&mut statement, table, window)?;
        statement.push_sql(" LIMIT 1)");
        Ok(statement)
    }

    /// Whether the service's spans or logs name `version` in the window (`reportsVersion`):
    /// what a deploy's version must pass before telemetry is read by it. A deploy can name a
    /// version the service never reports (a pipeline's "2.3.2" beside an SDK's "v2.3.2", or
    /// none), and read by it, the deployed fix would look silent.
    pub async fn reports_version(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        version: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<bool, String> {
        let window = FixTelemetryWindow {
            project_id,
            service_id: Some(service_id),
            from,
            to,
            version: Some(version.to_string()),
        };
        for table in [SPAN_TABLE, LOG_TABLE] {
            let rows = self.rows(&Self::exists_statement(table, &window)?).await?;
            if rows.first().is_some_and(|row| count(row, "cnt") > 0) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// An operation's spans in the window and their p99, in milliseconds (`measureLatency`): the
    /// service's spans of that name, or all of the service's when it names none, as the traces
    /// table measures them.
    pub async fn measure_latency(
        &self,
        window: &FixTelemetryWindow,
        span_name: Option<&str>,
    ) -> Result<PerformanceMeasure, String> {
        let mut statement = Statement::from_sql(
            "SELECT count() AS cnt, quantile(0.99)(durationUnixNano) / 1000000 AS p99_ms, \
             toString(primaryEntityId) AS g0 FROM SpanItemV3 WHERE projectId = ",
        );
        statement
            .push_param(ChParamType::String, window.project_id.to_string())
            .push_sql(" AND startTime >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.from))
            .push_sql(" AND startTime <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.to))
            .push_sql(" AND retentionDate >= now()")
            .push_sql(SERVICES_ONLY);
        if let Some(service_id) = window.service_id {
            push_services(&mut statement, &[service_id]);
        }
        if let Some(span_name) = span_name {
            statement.push_sql(" AND name IN (");
            statement.push_text_param(span_name, ParamOptions::plain());
            statement.push_sql(")");
        }
        if let Some(version) = window.version.as_deref() {
            push_version(&mut statement, version)?;
        }
        statement.push_sql(" GROUP BY g0 ORDER BY cnt DESC LIMIT 1");
        let settings = QuerySettings {
            bound_scan_memory: true,
            ..QuerySettings::interactive()
        };
        let rows = self
            .clickhouse
            .query_statement_rows::<Value>(&statement, &settings)
            .await
            .map_err(|error| error.to_string())?;
        let row = rows.first();
        Ok(PerformanceMeasure {
            span_count: row.map_or(0, |row| count(row, "cnt")),
            p99_ms: row.map_or(0.0, |row| number(row, "p99_ms")),
        })
    }

    /// An operation's spans in the window and how many failed (`measureOperationFailure`):
    /// the service's spans of that name, as the traces table counts them.
    pub async fn measure_operation_failure(
        &self,
        window: &FixTelemetryWindow,
        span_name: &str,
    ) -> Result<OperationFailureMeasure, String> {
        let mut statement = Statement::from_sql(
            "SELECT count() AS cnt, countIf(statusCode = 2) AS err_cnt, \
             toString(primaryEntityId) AS g0 FROM SpanItemV3 WHERE projectId = ",
        );
        statement
            .push_param(ChParamType::String, window.project_id.to_string())
            .push_sql(" AND startTime >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.from))
            .push_sql(" AND startTime <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.to))
            .push_sql(" AND retentionDate >= now()")
            .push_sql(SERVICES_ONLY);
        if let Some(service_id) = window.service_id {
            push_services(&mut statement, &[service_id]);
        }
        statement.push_sql(" AND name IN (");
        statement.push_text_param(span_name, ParamOptions::plain());
        statement.push_sql(")");
        if let Some(version) = window.version.as_deref() {
            push_version(&mut statement, version)?;
        }
        statement.push_sql(" GROUP BY g0 ORDER BY cnt DESC LIMIT 1");
        let settings = QuerySettings {
            bound_scan_memory: true,
            ..QuerySettings::interactive()
        };
        let rows = self
            .clickhouse
            .query_statement_rows::<Value>(&statement, &settings)
            .await
            .map_err(|error| error.to_string())?;
        let row = rows.first();
        Ok(OperationFailureMeasure {
            span_count: row.map_or(0, |row| count(row, "cnt")),
            failed_span_count: row.map_or(0, |row| count(row, "err_cnt")),
        })
    }

    /// A service's exceptions in the window, and how many carried a stack trace
    /// (`measureServiceStackTraces`): each occurrence once - a repeat counts on the one it
    /// repeats - and in one release when asked.
    pub async fn measure_service_stack_traces(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        version: Option<&str>,
    ) -> Result<MissingStackTraceMeasure, String> {
        let mut statement = Statement::from_sql(
            "SELECT count() AS totalCnt, countIf(notEmpty(trimBoth(ifNull(stackTrace, '')))) \
             AS withStackCnt FROM ExceptionItemV3 WHERE projectId = ",
        );
        statement
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(from))
            .push_sql(" AND time <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(to))
            .push_sql(" AND retentionDate >= now() AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id.to_string())
            .push_sql(" AND duplicateOf = ''");
        if let Some(version) = version {
            statement.push_sql(" AND release = ");
            statement.push_text_param(version, ParamOptions::plain());
        }
        let rows = self.rows(&statement).await?;
        let row = rows.first();
        Ok(MissingStackTraceMeasure {
            total_count: row.map_or(0, |row| count(row, "totalCnt")),
            with_stack_trace_count: row.map_or(0, |row| count(row, "withStackCnt")),
        })
    }
}
