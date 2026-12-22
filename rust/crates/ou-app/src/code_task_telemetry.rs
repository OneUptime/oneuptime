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
        primary_entity_id: row
            .get("primaryEntityId")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(id.trim()).ok()),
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
            &in_project(props, project_id),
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
            &in_project(props, project_id),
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::request::Parts;
    use chrono::Duration as ChronoDuration;
    use ou_analytics_api::caller::CallerResolver;
    use ou_analytics_api::scope::CallerContext;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};

    struct TestCallers;

    #[async_trait]
    impl CallerResolver for TestCallers {
        async fn resolve_caller(
            &self,
            _request: &Parts,
            _body: Option<&Value>,
        ) -> Result<CallerContext, AnalyticsApiError> {
            Err(AnalyticsApiError::NotAuthenticated("unused".to_string()))
        }
    }

    fn member_props(project_id: Uuid, permissions: &[&str]) -> InteractionProps {
        let pid = project_id.to_string();
        let mut props = InteractionProps::for_user("user-1", Some(&pid));
        props.user_tenant_access_permission.insert(
            pid,
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|permission| UserPermission {
                        permission: (*permission).to_string(),
                        label_ids: Vec::new(),
                        is_block_permission: false,
                        scope: None,
                        team_id: None,
                        team_name: None,
                    })
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    #[test]
    fn span_of_reads_object_id_wrapper_plain_string_attributes_and_numbers() {
        let service_id = Uuid::new_v4();
        let wrapped = json!({
            "spanId": "span-1",
            "parentSpanId": "span-0",
            "name": "GET /orders",
            "durationUnixNano": "2500000",
            "statusCode": 2,
            "startTimeUnixNano": "1700000000000000000",
            "endTimeUnixNano": 1_700_000_000_002_500_000.0_f64,
            "attributes": {
                "http.method": "GET",
                "http.status_code": 500,
                "ignored": null
            },
            "primaryEntityId": {
                "_type": "ObjectID",
                "value": service_id.to_string()
            }
        });
        let span = span_of(&wrapped);
        assert_eq!(span.span_id, "span-1");
        assert_eq!(span.parent_span_id, "span-0");
        assert_eq!(span.name, "GET /orders");
        assert_eq!(span.duration_unix_nano, 2_500_000.0);
        assert!(span.is_error);
        assert_eq!(span.primary_entity_id, Some(service_id));
        assert_eq!(
            span.attributes.get("http.method").map(String::as_str),
            Some("GET")
        );
        assert_eq!(
            span.attributes.get("http.status_code").map(String::as_str),
            Some("500")
        );
        assert!(!span.attributes.contains_key("ignored"));

        // Plain UUID string also parses cleanly; missing or invalid yields None.
        let plain_id = Uuid::new_v4();
        let plain = json!({
            "spanId": "span-2",
            "statusCode": 1,
            "primaryEntityId": plain_id.to_string()
        });
        let plain_span = span_of(&plain);
        assert!(!plain_span.is_error);
        assert_eq!(plain_span.primary_entity_id, Some(plain_id));
        assert_eq!(
            span_of(&json!({"primaryEntityId": null})).primary_entity_id,
            None
        );
    }

    #[test]
    fn line_of_and_database_error_map_wire_shapes() {
        let line = line_of(&json!({
            "time": { "_type": "DateTime", "value": "2026-04-01T12:34:56.789Z" },
            "severityText": "ERROR",
            "body": "connection reset",
            "traceId": "trace-abc",
            "spanId": "span-xyz"
        }));
        assert!(line.time.is_some());
        assert_eq!(line.severity, "ERROR");
        assert_eq!(line.body, "connection reset");
        assert_eq!(line.trace_id, "trace-abc");
        assert_eq!(line.span_id, "span-xyz");

        assert!(matches!(
            database_error(AnalyticsApiError::NotAuthorized("no".to_string())),
            DbError::NotAuthorized(_)
        ));
        assert!(matches!(
            database_error(AnalyticsApiError::NotAuthenticated("login".to_string())),
            DbError::NotAuthorized(_)
        ));
        assert!(matches!(
            database_error(AnalyticsApiError::BadData("bad".to_string())),
            DbError::BadData(_)
        ));
        assert!(matches!(
            database_error(AnalyticsApiError::Internal("boom".to_string())),
            DbError::Database(_)
        ));
    }

    #[tokio::test]
    async fn trace_spans_and_log_lines_round_trip_primary_entity_id_and_pin_tenant(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, ch) = ou_testkit::or_skip!(
            ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "LogItemV3"]).await?
        );
        let project_a = Uuid::new_v4();
        let project_b = Uuid::new_v4();
        let service_a = Uuid::new_v4();
        let now = Utc::now();
        let ts_ch = now.format("%Y-%m-%d %H:%M:%S%.3f").to_string();
        let retention_ch = (now + ChronoDuration::days(7))
            .format("%Y-%m-%d %H:%M:%S%.3f")
            .to_string();

        let span_row = format!(
            "{}\n",
            json!({
                "projectId": project_a.to_string(),
                "primaryEntityId": service_a.to_string(),
                "traceId": "trace-roundtrip-1",
                "spanId": "span-roundtrip-1",
                "parentSpanId": "",
                "name": "checkout.charge",
                "startTime": ts_ch,
                "endTime": ts_ch,
                "startTimeUnixNano": 1_700_000_000_000_000_000_u64,
                "endTimeUnixNano": 1_700_000_000_005_000_000_u64,
                "durationUnixNano": 5_000_000_u64,
                "statusCode": 2_i8,
                "attributes": { "env": "prod" },
                "retentionDate": retention_ch,
            })
        );
        ch.insert_json_each_row_bytes("SpanItemV3", span_row.as_bytes())
            .await?;

        let log_row = format!(
            "{}\n",
            json!({
                "projectId": project_a.to_string(),
                "primaryEntityId": service_a.to_string(),
                "time": ts_ch,
                "timeUnixNano": 1_700_000_000_000_000_000_u64,
                "severityText": "ERROR",
                "severityNumber": 17_i32,
                "body": "payment gateway timed out",
                "traceId": "trace-roundtrip-1",
                "spanId": "span-roundtrip-1",
                "retentionDate": retention_ch,
            })
        );
        ch.insert_json_each_row_bytes("LogItemV3", log_row.as_bytes())
            .await?;

        let state = Arc::new(AnalyticsApiState::new(ch, Arc::new(TestCallers)));
        let reads = AnalyticsTelemetryReads::new(state);
        let props_a = member_props(project_a, &["ProjectOwner"]);

        let spans = reads
            .trace_spans(&props_a, project_a, "trace-roundtrip-1", 10)
            .await?;
        assert_eq!(spans.len(), 1);
        assert_eq!(
            spans[0].primary_entity_id,
            Some(service_a),
            "ObjectID-wrapped primaryEntityId must round-trip through read_rows (#16157)"
        );
        assert!(spans[0].is_error);

        let logs = reads
            .log_lines(
                &props_a,
                project_a,
                &LogSearch {
                    service_id: Some(service_a),
                    since: now - ChronoDuration::minutes(5),
                    until: now + ChronoDuration::minutes(5),
                    text: "gateway timed out".to_string(),
                    limit: 10,
                },
            )
            .await?;
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].body, "payment gateway timed out");

        // Cross-project read is refused because trace_spans & log_lines pin props to `project_id`.
        let mut multi_props = member_props(project_a, &["ProjectOwner"]);
        multi_props.tenant_id = None;
        assert!(matches!(
            reads
                .trace_spans(&multi_props, project_b, "trace-roundtrip-1", 10)
                .await,
            Err(DbError::NotAuthorized(_))
        ));
        assert!(matches!(
            reads
                .log_lines(
                    &multi_props,
                    project_b,
                    &LogSearch {
                        service_id: None,
                        since: now - ChronoDuration::minutes(5),
                        until: now + ChronoDuration::minutes(5),
                        text: "gateway".to_string(),
                        limit: 10,
                    },
                )
                .await,
            Err(DbError::NotAuthorized(_))
        ));
        Ok(())
    }
}
