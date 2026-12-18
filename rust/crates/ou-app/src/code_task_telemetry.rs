//! The traces, logs and profiles a person adds to a request in Code, read for them through the
//! analytics API's own checks (`ou_analytics_api::reads`): the same rows their Traces and Logs
//! pages show, and the same answers their Profiles page reads.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_analytics_api::reads::{read_rows, RowsAsk};
use ou_analytics_api::{AnalyticsApiError, AnalyticsApiState};
use ou_db_ch::SortOrder;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// Telemetry read over the analytics API's state.
#[derive(Debug, Clone)]
pub struct AnalyticsTelemetryReads(Arc<AnalyticsApiState>);

impl AnalyticsTelemetryReads {
    /// Reads with `state`: its ClickHouse, and how it tells what a caller may read.
    pub fn new(state: Arc<AnalyticsApiState>) -> Self {
        Self(state)
    }
}

/// A refusal of the person's as one; anything else as the server's own failure.
fn database_error(error: AnalyticsApiError) -> DbError {
    match error {
        AnalyticsApiError::NotAuthorized(message)
        | AnalyticsApiError::NotAuthenticated(message)
        | AnalyticsApiError::Refused(_, message) => DbError::NotAuthorized(message),
        AnalyticsApiError::BadData(message) => DbError::BadData(message),
        other => DbError::Database(other.to_string()),
    }
}

/// `props`, pinned to the project the read is in: a read across the person's projects would
/// read another's profiles.
fn in_project(props: &InteractionProps, project_id: Uuid) -> InteractionProps {
    props.pinned_to_tenant(&project_id.to_string())
}

fn text(row: &Value, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn span_of(row: &Value) -> TraceSpan {
    // ClickHouse writes a 64-bit number as text.
    let number = |column: &str| match row.get(column) {
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        Some(value) => value.as_f64().unwrap_or(0.0),
        None => 0.0,
    };
    let attributes = row
        .get("attributes")
        .and_then(Value::as_object)
        .map(|attributes| {
            attributes
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| {
                    let text = match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (key.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default();
    TraceSpan {
        span_id: text(row, "spanId"),
        parent_span_id: text(row, "parentSpanId"),
        name: text(row, "name"),
        duration_unix_nano: number("durationUnixNano"),
        // OpenTelemetry's `STATUS_CODE_ERROR`.
        is_error: number("statusCode") == 2.0,
        start_time_unix_nano: number("startTimeUnixNano"),
        end_time_unix_nano: number("endTimeUnixNano"),
        attributes,
        primary_entity_id: Uuid::parse_str(text(row, "primaryEntityId").trim()).ok(),
    }
}

fn line_of(row: &Value) -> LogLine {
    LogLine {
        time: row
            .pointer("/time/value")
            .and_then(Value::as_str)
            .and_then(|time| DateTime::parse_from_rfc3339(time).ok())
            .map(|time| time.with_timezone(&Utc)),
        severity: text(row, "severityText"),
        body: text(row, "body"),
        trace_id: text(row, "traceId"),
        span_id: text(row, "spanId"),
    }
}

#[async_trait]
impl TelemetryReads for AnalyticsTelemetryReads {
    async fn trace_spans(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        trace_id: &str,
        limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        let rows = read_rows(
            &self.0,
            props,
            RowsAsk {
                table: "SpanItemV3",
                query: Map::from_iter([
                    ("projectId".to_string(), json!(project_id.to_string())),
                    ("traceId".to_string(), json!(trace_id)),
                ]),
                select: &[
                    "spanId",
                    "parentSpanId",
                    "name",
                    "startTimeUnixNano",
                    "endTimeUnixNano",
                    "durationUnixNano",
                    "statusCode",
                    "attributes",
                    "primaryEntityId",
                ],
                sort: ("startTimeUnixNano", SortOrder::Asc),
                limit,
            },
        )
        .await
        .map_err(database_error)?;
        Ok(rows.iter().map(span_of).collect())
    }

    async fn profile_types(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        ou_analytics_api::reads::profile_types(&self.0, &in_project(props, project_id), body)
            .await
            .map_err(database_error)
    }

    async fn function_list(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        ou_analytics_api::reads::function_list(&self.0, &in_project(props, project_id), body)
            .await
            .map_err(database_error)
    }

    async fn function_focus(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        ou_analytics_api::reads::function_focus(&self.0, &in_project(props, project_id), body)
            .await
            .map_err(database_error)
    }

    async fn log_lines(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        search: &LogSearch,
    ) -> Result<Vec<LogLine>, DbError> {
        let at = |time: DateTime<Utc>| time.to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut query = Map::from_iter([
            ("projectId".to_string(), json!(project_id.to_string())),
            (
                "time".to_string(),
                json!({
                    "_type": "InBetween",
                    "startValue": at(search.since),
                    "endValue": at(search.until),
                }),
            ),
            (
                "body".to_string(),
                json!({ "_type": "Search", "value": search.text }),
            ),
        ]);
        if let Some(service_id) = search.service_id {
            query.insert("primaryEntityId".to_string(), json!(service_id.to_string()));
        }
        let rows = read_rows(
            &self.0,
            props,
            RowsAsk {
                table: "LogItemV3",
                query,
                select: &["time", "severityText", "body", "traceId", "spanId"],
                sort: ("time", SortOrder::Desc),
                limit: search.limit,
            },
        )
        .await
        .map_err(database_error)?;
        Ok(rows.iter().map(line_of).collect())
    }
}
