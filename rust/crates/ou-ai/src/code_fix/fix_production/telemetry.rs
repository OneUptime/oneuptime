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

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use serde_json::json;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn precise(at: DateTime<Utc>) -> String {
        at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
    }

    fn to_second(at: DateTime<Utc>) -> String {
        at.format("%Y-%m-%d %H:%M:%S").to_string()
    }

    #[test]
    fn helpers_parse_numbers_counts_and_build_service_filters() {
        assert_eq!(number(&json!({"n": 12.5}), "n"), 12.5);
        assert_eq!(number(&json!({"n": " 42.5 "}), "n"), 42.5);
        assert_eq!(number(&json!({"n": -9.0}), "n"), 0.0);
        assert_eq!(number(&json!({"n": "not-a-number"}), "n"), 0.0);
        assert_eq!(number(&json!({}), "n"), 0.0);
        assert_eq!(count(&json!({"c": "19"}), "c"), 19);

        let mut empty = Statement::from_sql("SELECT 1 WHERE 1=1");
        push_services(&mut empty, &[]);
        assert_eq!(empty.sql, "SELECT 1 WHERE 1=1");

        let s1 = Uuid::new_v4();
        let s2 = Uuid::new_v4();
        let mut two = Statement::from_sql("SELECT 1 WHERE 1=1");
        push_services(&mut two, &[s1, s2]);
        assert!(two.sql.contains("primaryEntityId IN ("));
        assert!(two.sql.contains(", "));
    }

    #[tokio::test]
    async fn reads_all_fix_production_telemetry_signals_against_clickhouse() -> TestResult {
        let Some((_ch, clickhouse)) = ou_db_ch::testing::fresh_clickhouse_tables(&[
            "SpanItemV3",
            "LogItemV3",
            "MetricItemV3",
            "ExceptionItemV3",
        ])
        .await?
        else {
            return Ok(());
        };
        let telemetry = FixProductionTelemetry::new(clickhouse.clone());
        assert!(format!("{telemetry:?}").contains("FixProductionTelemetry"));

        let project_id = Uuid::new_v4();
        let service_id = Uuid::new_v4();
        let now = Utc::now();
        let from = now - Duration::hours(2);
        let to = now + Duration::minutes(5);
        let t1 = now - Duration::minutes(30);
        let t2 = now - Duration::minutes(20);
        let retention = to_second(now + Duration::days(30));

        // 1. Insert spans (two versions, error + ok, trace IDs for silent failures, attributes).
        let trace_logged = Uuid::new_v4().simple().to_string();
        let trace_silent = Uuid::new_v4().simple().to_string();
        let spans_ndjson = [
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "startTime": precise(t1),
                "endTime": precise(t1 + Duration::milliseconds(150)),
                "startTimeUnixNano": t1.timestamp_nanos_opt().unwrap_or_default(),
                "endTimeUnixNano": (t1 + Duration::milliseconds(150)).timestamp_nanos_opt().unwrap_or_default(),
                "durationUnixNano": 150_000_000_i64,
                "traceId": trace_logged,
                "spanId": "0000000000000001",
                "statusCode": 2,
                "name": "checkout.pay",
                "kind": "SPAN_KIND_SERVER",
                "isRootSpan": true,
                "attributes": { "resource.service.version": "v2.0.0", "order.id": "123" },
                "attributeKeys": ["resource.service.version", "order.id"],
                "retentionDate": retention,
                "createdAt": to_second(t1),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "startTime": precise(t2),
                "endTime": precise(t2 + Duration::milliseconds(300)),
                "startTimeUnixNano": t2.timestamp_nanos_opt().unwrap_or_default(),
                "endTimeUnixNano": (t2 + Duration::milliseconds(300)).timestamp_nanos_opt().unwrap_or_default(),
                "durationUnixNano": 300_000_000_i64,
                "traceId": trace_silent,
                "spanId": "0000000000000002",
                "statusCode": 2,
                "name": "checkout.pay",
                "kind": "SPAN_KIND_SERVER",
                "isRootSpan": true,
                "attributes": { "resource.service.version": "v2.0.0" },
                "attributeKeys": ["resource.service.version"],
                "retentionDate": retention,
                "createdAt": to_second(t2),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "startTime": precise(t2),
                "endTime": precise(t2 + Duration::milliseconds(50)),
                "startTimeUnixNano": t2.timestamp_nanos_opt().unwrap_or_default(),
                "endTimeUnixNano": (t2 + Duration::milliseconds(50)).timestamp_nanos_opt().unwrap_or_default(),
                "durationUnixNano": 50_000_000_i64,
                "traceId": Uuid::new_v4().simple().to_string(),
                "spanId": "0000000000000003",
                "statusCode": 1,
                "name": "checkout.pay",
                "kind": "SPAN_KIND_SERVER",
                "isRootSpan": true,
                "attributes": { "resource.service.version": "v2.0.0" },
                "attributeKeys": ["resource.service.version"],
                "retentionDate": retention,
                "createdAt": to_second(t2),
            }),
        ]
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
        clickhouse
            .insert_json_each_row_bytes("SpanItemV3Local", spans_ndjson.as_bytes())
            .await?;

        // 2. Insert logs (Error, Fatal, Info; with/without traceId; matching search text and pattern; log-only version).
        let logs_ndjson = [
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": precise(t1),
                "timeUnixNano": t1.timestamp_nanos_opt().unwrap_or_default(),
                "traceId": trace_logged,
                "severityText": "Error",
                "body": "Payment declined for order 12345",
                "attributes": { "resource.service.version": "v2.0.0", "payment.provider": "stripe" },
                "attributeKeys": ["resource.service.version", "payment.provider"],
                "retentionDate": retention,
                "createdAt": to_second(t1),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": precise(t2),
                "timeUnixNano": t2.timestamp_nanos_opt().unwrap_or_default(),
                "traceId": "",
                "severityText": "Fatal",
                "body": "Fatal database crash",
                "attributes": { "resource.service.version": "v2.0.0" },
                "attributeKeys": ["resource.service.version"],
                "retentionDate": retention,
                "createdAt": to_second(t2),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": precise(t2),
                "timeUnixNano": t2.timestamp_nanos_opt().unwrap_or_default(),
                "traceId": "",
                "severityText": "Info",
                "body": "heartbeat ok",
                "attributes": { "resource.service.version": "v-log-only" },
                "attributeKeys": ["resource.service.version"],
                "retentionDate": retention,
                "createdAt": to_second(t2),
            }),
        ]
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
        clickhouse
            .insert_json_each_row_bytes("LogItemV3Local", logs_ndjson.as_bytes())
            .await?;

        // 3. Insert metrics (exploded name pattern + prefixes + mean).
        let metrics_ndjson = [
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "name": "job.1001.duration",
                "time": precise(t1),
                "timeUnixNano": t1.timestamp_nanos_opt().unwrap_or_default(),
                "metricPointType": "Gauge",
                "value": 10.0,
                "attributes": {},
                "entityKeys": [],
                "retentionDate": retention,
                "createdAt": to_second(t1),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "name": "job.2002.duration",
                "time": precise(t2),
                "timeUnixNano": t2.timestamp_nanos_opt().unwrap_or_default(),
                "metricPointType": "Gauge",
                "value": 20.0,
                "attributes": {},
                "entityKeys": [],
                "retentionDate": retention,
                "createdAt": to_second(t2),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "name": "http.server.duration",
                "time": precise(t1),
                "timeUnixNano": t1.timestamp_nanos_opt().unwrap_or_default(),
                "metricPointType": "Gauge",
                "value": 100.0,
                "attributes": {},
                "entityKeys": [],
                "retentionDate": retention,
                "createdAt": to_second(t1),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "name": "http.server.duration",
                "time": precise(t2),
                "timeUnixNano": t2.timestamp_nanos_opt().unwrap_or_default(),
                "metricPointType": "Gauge",
                "value": 200.0,
                "attributes": {},
                "entityKeys": [],
                "retentionDate": retention,
                "createdAt": to_second(t2),
            }),
        ]
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
        clickhouse
            .insert_json_each_row_bytes("MetricItemV3Local", metrics_ndjson.as_bytes())
            .await?;

        // 4. Insert exceptions (with & without stack traces, across releases, plus a duplicate).
        let exceptions_ndjson = [
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": precise(t1),
                "timeUnixNano": t1.timestamp_nanos_opt().unwrap_or_default(),
                "exceptionType": "TypeError",
                "fingerprint": "fp-1",
                "stackTrace": "at pay (src/pay.ts:10:2)",
                "release": "v2.0.0",
                "duplicateOf": "",
                "retentionDate": retention,
                "createdAt": to_second(t1),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": precise(t2),
                "timeUnixNano": t2.timestamp_nanos_opt().unwrap_or_default(),
                "exceptionType": "TypeError",
                "fingerprint": "fp-2",
                "stackTrace": "",
                "release": "v2.0.0",
                "duplicateOf": "",
                "retentionDate": retention,
                "createdAt": to_second(t2),
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "primaryEntityType": "OpenTelemetry",
                "time": precise(t2),
                "timeUnixNano": t2.timestamp_nanos_opt().unwrap_or_default(),
                "exceptionType": "TypeError",
                "fingerprint": "fp-dup",
                "stackTrace": "",
                "release": "v2.0.0",
                "duplicateOf": "orig-1",
                "retentionDate": retention,
                "createdAt": to_second(t2),
            }),
        ]
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
        clickhouse
            .insert_json_each_row_bytes("ExceptionItemV3Local", exceptions_ndjson.as_bytes())
            .await?;

        let window = FixTelemetryWindow {
            project_id,
            service_id: Some(service_id),
            from,
            to,
            version: None,
        };
        let versioned = FixTelemetryWindow {
            version: Some("v2.0.0".to_string()),
            ..window.clone()
        };

        // Error logs: all, search_text, pattern.
        let all_err = telemetry.measure_error_logs(&window, None, None).await?;
        assert_eq!(all_err.matched_count, 2.0);
        let search_err = telemetry
            .measure_error_logs(&versioned, Some("Payment declined"), None)
            .await?;
        assert_eq!(search_err.matched_count, 1.0);
        let pattern_err = telemetry
            .measure_error_logs(&window, None, Some("Fatal database crash"))
            .await?;
        assert_eq!(pattern_err.matched_count, 1.0);

        // Noisy log: search_text, sampled pattern match, sampled with no pattern.
        let noisy_search = telemetry
            .measure_noisy_log(&window, service_id, Some("heartbeat"), None)
            .await?;
        assert_eq!(noisy_search.matched_count, 1.0);
        assert_eq!(noisy_search.total_count, 3.0);
        let noisy_pattern = telemetry
            .measure_noisy_log(&window, service_id, None, Some("heartbeat ok"))
            .await?;
        assert_eq!(noisy_pattern.matched_count, 1.0);
        assert_eq!(noisy_pattern.total_count, 3.0);
        let noisy_none = telemetry
            .measure_noisy_log(&window, service_id, None, None)
            .await?;
        assert_eq!(noisy_none.matched_count, 0.0);
        assert_eq!(noisy_none.total_count, 3.0);

        // Log trace context.
        let traced = telemetry.measure_log_trace_context(&window).await?;
        assert_eq!(traced.matched_count, 1.0);
        assert_eq!(traced.total_count, 3.0);

        // Silent failures: matching operation + empty operation.
        let silent = telemetry
            .measure_silent_failures(&window, service_id, "checkout.pay")
            .await?;
        assert_eq!(silent.matched_count, 1.0);
        assert_eq!(silent.total_count, 2.0);
        let empty_silent = telemetry
            .measure_silent_failures(&window, service_id, "does.not.exist")
            .await?;
        assert_eq!(empty_silent.total_count, 0.0);

        // Metrics: exploded names, prefixes + all, mean.
        let exploded = telemetry
            .measure_exploded_metric_names(&window, "job.{id}.duration")
            .await?;
        assert_eq!(exploded.value, 2.0);
        assert_eq!(exploded.sample_count, 4.0);
        let all_metrics = telemetry.measure_service_metrics(&window, &[]).await?;
        assert_eq!(all_metrics, 4.0);
        let prefixed = telemetry
            .measure_service_metrics(&window, &["http.".to_string(), "job.".to_string()])
            .await?;
        assert_eq!(prefixed, 4.0);
        let mean = telemetry
            .measure_metric_mean(&window, "http.server.duration")
            .await?;
        assert_eq!(mean.value, 150.0);
        assert_eq!(mean.sample_count, 2.0);

        // Signal counts: spans-only, logs-only, both.
        let spans_only = telemetry
            .count_signals(&window, &[TelemetryFixSignal::Spans])
            .await?;
        assert_eq!((spans_only.spans, spans_only.logs), (3, 0));
        let both = telemetry
            .count_signals(
                &window,
                &[TelemetryFixSignal::Spans, TelemetryFixSignal::Logs],
            )
            .await?;
        assert_eq!((both.spans, both.logs), (3, 3));

        // find_texts: empty early return + all 4 kinds in fix order.
        assert!(telemetry
            .find_texts(&window, &[], &["x".to_string()])
            .await?
            .is_empty());
        assert!(telemetry
            .find_texts(&window, &[TelemetryArrivalKind::SpanName], &[])
            .await?
            .is_empty());
        let arrivals = telemetry
            .find_texts(
                &window,
                &[
                    TelemetryArrivalKind::SpanName,
                    TelemetryArrivalKind::SpanAttribute,
                    TelemetryArrivalKind::LogAttribute,
                    TelemetryArrivalKind::LogBody,
                ],
                &[
                    "checkout.pay".to_string(),
                    "order.id".to_string(),
                    "payment.provider".to_string(),
                    "heartbeat ok".to_string(),
                    "not.there".to_string(),
                ],
            )
            .await?;
        assert_eq!(arrivals.len(), 4);
        assert_eq!(arrivals[0].kind, TelemetryArrivalKind::SpanName);
        assert_eq!(arrivals[1].kind, TelemetryArrivalKind::SpanAttribute);
        assert_eq!(arrivals[2].kind, TelemetryArrivalKind::LogAttribute);
        assert_eq!(arrivals[3].kind, TelemetryArrivalKind::LogBody);

        // reports_version: found on span, found on log only, not found.
        assert!(
            telemetry
                .reports_version(project_id, service_id, "v2.0.0", from, to)
                .await?
        );
        assert!(
            telemetry
                .reports_version(project_id, service_id, "v-log-only", from, to)
                .await?
        );
        assert!(
            !telemetry
                .reports_version(project_id, service_id, "v9.9.9", from, to)
                .await?
        );

        // measure_latency (with & without span_name, versioned) & measure_operation_failure.
        let lat_all = telemetry.measure_latency(&window, None).await?;
        assert_eq!(lat_all.span_count, 3);
        assert!(lat_all.p99_ms > 0.0);
        let lat_op = telemetry
            .measure_latency(&versioned, Some("checkout.pay"))
            .await?;
        assert_eq!(lat_op.span_count, 3);
        let op_fail = telemetry
            .measure_operation_failure(&versioned, "checkout.pay")
            .await?;
        assert_eq!(op_fail.span_count, 3);
        assert_eq!(op_fail.failed_span_count, 2);

        // measure_service_stack_traces (with & without version, excludes duplicateOf).
        let traces_all = telemetry
            .measure_service_stack_traces(project_id, service_id, from, to, None)
            .await?;
        assert_eq!(traces_all.total_count, 2);
        assert_eq!(traces_all.with_stack_trace_count, 1);
        let traces_v2 = telemetry
            .measure_service_stack_traces(project_id, service_id, from, to, Some("v2.0.0"))
            .await?;
        assert_eq!(traces_v2.total_count, 2);
        assert_eq!(traces_v2.with_stack_trace_count, 1);

        Ok(())
    }
}
