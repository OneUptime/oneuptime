//! The telemetry an incident or alert keeps of the check that opened it: its page asks for the
//! rows the check read, and records an earlier build wrote get theirs.

use crate::anomalies::Project;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_analytics_api::reads::count_rows_as;
use ou_db_pg::testing::UnreadableRows;
use ou_db_pg::InteractionProps;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::telemetry_monitor::repair_former_telemetry_queries;
use serde_json::{json, Map, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// How many rows of a table a page shows for a query.
async fn shown(project: &Project, table: &str, query: Value) -> Result<u64, TestError> {
    let reader = InteractionProps {
        tenant_id: Some(project.seeded.project_id.to_string()),
        ..InteractionProps::root()
    };
    let query: Map<String, Value> = serde_json::from_value(query)?;
    let (clickhouse, pool) = (&project.clickhouse, &project.pool);
    let count = count_rows_as(clickhouse, pool, &reader, table, query, true).await;
    count.map_err(|error| format!("{table}: {error:?}").into())
}

/// The telemetry that the incident of a monitor keeps, and its root cause.
async fn kept(project: &Project, monitor: Uuid) -> Result<(Value, String), TestError> {
    let kept = sqlx::query_as(
        r#"SELECT "telemetryQuery", "rootCause" FROM "Incident"
           JOIN "IncidentMonitor" ON "incidentId" = "Incident"."_id" WHERE "monitorId" = $1"#,
    );
    Ok(kept.bind(monitor).fetch_one(&project.pool).await?)
}

fn above_none(check_on: &str) -> Value {
    json!({
        "checkOn": check_on, "filterType": "Greater Than", "value": 0,
        "metricMonitorOptions": { "metricAlias": "a" },
    })
}

/// What a page asks the metrics for to draw the first query of a chart: the query's own filters,
/// and over them what the monitor narrowed it to.
fn asked_by_the_chart(kept: &Value) -> Value {
    let query = &kept["metricViewData"]["queryConfigs"][0]["metricQueryData"]["filterData"];
    let mut attributes = query["attributes"].as_object().cloned().unwrap_or_default();
    let added = kept["metricQueryScopes"][0].as_object().cloned();
    attributes.extend(added.unwrap_or_default());
    json!({
        "name": query["metricName"],
        "time": kept["metricViewData"]["startAndEndDate"],
        "attributes": attributes,
    })
}

/// The incident's tabs showed nothing: it kept the settings of the step, which no page reads. Its
/// root cause names what was found, and the window it was found in.
#[tokio::test]
async fn the_page_of_an_incident_shows_what_its_check_read() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let (now, before) = (
        project.now - ChronoDuration::seconds(90),
        project.now - ChronoDuration::minutes(9),
    );
    let gold = json!({ "tier": "gold" });
    let end = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    // (the monitor, its table and time, its settings, what it checks and finds, a row it reads,
    // what makes one it does not)
    let cases = [
        (
            (monitor_type::LOGS, "LogItemV3", "time"),
            (
                "logMonitor",
                json!({
                    "lastXSecondsOfLogs": 300, "telemetryServiceIds": [service],
                    "severityTexts": ["Error"], "body": "refused", "attributes": gold,
                }),
            ),
            ("Log Count", "Log Count was 2, above the 0 threshold."),
            json!({ "body": "was Refused", "severityText": "Error", "attributes": gold }),
            vec![
                json!({ "severityText": "Warning" }),
                json!({ "body": "taken" }),
                json!({ "attributes": {} }),
            ],
        ),
        (
            (monitor_type::TRACES, "SpanItemV3", "startTime"),
            (
                "traceMonitor",
                json!({
                    "lastXSecondsOfSpans": 300, "telemetryServiceIds": [service],
                    "spanStatuses": [2], "spanName": "pay", "minimumDurationInMs": 1.5,
                }),
            ),
            ("Span Count", "Span Count was 2, above the 0 threshold."),
            json!({
                "endTime": end(now), "traceId": "t", "spanId": "s", "name": "POST /pay",
                "statusCode": 2, "durationUnixNano": 1_500_000,
            }),
            vec![
                json!({ "statusCode": 1 }),
                json!({ "name": "GET /cart" }),
                json!({ "durationUnixNano": 1_499_999 }),
            ],
        ),
        (
            (monitor_type::EXCEPTIONS, "ExceptionItemV3", "time"),
            (
                "exceptionMonitor",
                json!({
                    "lastXSecondsOfExceptions": 300, "telemetryServiceIds": [service],
                    "exceptionTypes": ["TypeError"], "environments": ["production"],
                    "message": "undefined", "unhandledOnly": true,
                }),
            ),
            (
                "Exception Count",
                "Exception Count was 2, above the 0 threshold.",
            ),
            json!({
                "fingerprint": "f", "exceptionType": "TypeError", "message": "x is undefined",
                "environment": "production", "escaped": true,
            }),
            vec![
                json!({ "exceptionType": "RangeError" }),
                json!({ "environment": "staging" }),
                json!({ "escaped": false }),
                json!({ "message": "x is null" }),
            ],
        ),
        (
            (monitor_type::SECURITY_EVENTS, "SecurityEventItemV1", "time"),
            (
                "securityEventsMonitor",
                json!({
                    "lastXSecondsOfEvents": 300, "telemetryServiceIds": [service],
                    "severityNames": ["High"], "classNames": ["Authentication"],
                    "messageContains": "denied",
                }),
            ),
            (
                "Security Event Count",
                "Security Event Count was 2, above the 0 threshold.",
            ),
            json!({ "message": "denied", "severityName": "High", "className": "Authentication" }),
            vec![
                json!({ "severityName": "Low" }),
                json!({ "className": "Network" }),
                json!({ "message": "let in" }),
            ],
        ),
        (
            (monitor_type::LLM, "SpanItemV3", "startTime"),
            (
                "llmMonitor",
                json!({ "lastXSecondsOfCalls": 300, "telemetryServiceIds": [service] }),
            ),
            ("AI Answers", "AI Answers was 2, above the 0 threshold."),
            json!({
                "endTime": end(now), "traceId": "a", "spanId": "b", "name": "chat",
                "statusCode": 1, "isLlmSpan": true, "llmRequestModel": "model-1",
                "llmCallKind": "answer",
            }),
            vec![json!({ "isLlmSpan": false, "llmRequestModel": null, "llmCallKind": "" })],
        ),
        (
            (monitor_type::HOST, "MetricItemV3", "time"),
            (
                "hostMonitor",
                json!({
                    "rollingTime": "Past 5 Minutes", "hostIdentifier": "web-1",
                    "metricViewConfig": { "queryConfigs": [{
                        "metricAliasData": {
                            "metricVariable": "a", "title": "CPU of web-1", "legendUnit": "1",
                        },
                        "metricQueryData": { "filterData": {
                            "metricName": "system.cpu.utilization", "aggegationType": "Max",
                            "attributes": { "state": "user", "resource.host.name": "before" },
                        } },
                    }] },
                }),
            ),
            (
                "Metric Value",
                "CPU of web-1 was 90.00% in 1 reading, above the 0.00% threshold.",
            ),
            json!({
                "name": "system.cpu.utilization", "metricPointType": "Gauge", "value": 0.9,
                "attributes": { "state": "user", "resource.host.name": "web-1" },
            }),
            vec![
                json!({ "attributes": { "state": "idle", "resource.host.name": "web-1" } }),
                json!({ "attributes": { "state": "user", "resource.host.name": "before" } }),
            ],
        ),
    ];
    let window = format!(
        "\n**Window Judged**: {} up to, but not including, ",
        (project.now - ChronoDuration::minutes(5)).format("%Y-%m-%d %H:%M:%S")
    );
    for ((monitor_type, table, time), settings, (check_on, found), row, others) in cases {
        let mut rows: Vec<Value> = [now, now, before]
            .into_iter()
            .map(|at| project.row(service, time, at, row.clone()))
            .collect();
        for other in &others {
            let mut fields = row.clone();
            for (field, value) in other.as_object().into_iter().flatten() {
                fields[field] = value.clone();
            }
            rows.push(project.row(service, time, now, fields));
        }
        project.insert(table, &rows).await?;
        let monitor = project
            .monitor(monitor_type, settings, above_none(check_on))
            .await?;
        let opened = project.incidents_opened(monitor, project.now).await?;
        assert_eq!(opened, 1, "{monitor_type}");

        let (kept, root_cause) = kept(&project, monitor).await?;
        for said in [found, &window] {
            assert!(root_cause.contains(said), "{said} in {root_cause}");
        }
        let asked = if kept["telemetryType"] == "Metric" {
            asked_by_the_chart(&kept)
        } else {
            kept["telemetryQuery"].clone()
        };
        let shown = shown(&project, table, asked).await?;
        assert_eq!(shown, 2, "{monitor_type}: {kept}");
    }
    Ok(())
}

/// Writes in place of the telemetry of a monitor's incident what an earlier build wrote there,
/// and an alert like it that is as old as the check.
async fn keep_as_before(project: &Project, monitor: Uuid, former: Value) -> TestResult {
    let change = sqlx::query(
        r#"UPDATE "Incident" SET "telemetryQuery" = $2
           WHERE "_id" IN (SELECT "incidentId" FROM "IncidentMonitor" WHERE "monitorId" = $1)"#,
    );
    change
        .bind(monitor)
        .bind(&former)
        .execute(&project.pool)
        .await?;
    let add = sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "monitorId", "createdAt",
               "telemetryQuery", "currentAlertStateId", "alertSeverityId")
           SELECT gen_random_uuid(), 1, "projectId", 'Before', $1, $3, $2, "_id",
               (SELECT "_id" FROM "AlertSeverity" WHERE "projectId" = $4 LIMIT 1)
           FROM "AlertState" WHERE "projectId" = $4 AND "isCreatedState""#,
    );
    add.bind(monitor)
        .bind(&former)
        .bind(project.now)
        .bind(project.seeded.project_id)
        .execute(&project.pool)
        .await?;
    Ok(())
}

/// What an earlier build kept is read by nobody: its records get what the same check keeps now.
#[tokio::test]
async fn the_records_of_an_earlier_build_get_their_telemetry() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let at = project.now - ChronoDuration::seconds(90);
    let log = json!({ "body": "refused", "severityText": "Error" });
    let point = json!({ "name": "queue.size", "metricPointType": "Gauge", "value": 7 });
    project
        .insert("LogItemV3", &[project.row(service, "time", at, log)])
        .await?;
    project
        .insert("MetricItemV3", &[project.row(service, "time", at, point)])
        .await?;
    let of_logs = json!({ "lastXSecondsOfLogs": 300, "severityTexts": ["Error"] });
    let of_metrics = json!({
        "rollingTime": "Past 5 Minutes", "telemetryServiceIds": [service],
        "metricViewConfig": { "formulaConfigs": [], "queryConfigs": [{
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": { "filterData": { "metricName": "queue.size" } },
        }] },
    });
    let mut expected = Vec::new();
    for (monitor_type, key, settings, check_on) in [
        (monitor_type::LOGS, "logMonitor", of_logs, "Log Count"),
        (
            monitor_type::METRICS,
            "metricMonitor",
            of_metrics,
            "Metric Value",
        ),
    ] {
        let monitor = project
            .monitor(monitor_type, (key, settings.clone()), above_none(check_on))
            .await?;
        let opened = project.incidents_opened(monitor, project.now).await?;
        assert_eq!(opened, 1, "{monitor_type}");
        let (mut telemetry, _) = kept(&project, monitor).await?;
        if let Some(telemetry) = telemetry.as_object_mut() {
            // Its check did not say what the queries were read with.
            telemetry.remove("metricQueryScopes");
        }
        expected.push((monitor, telemetry));
        keep_as_before(&project, monitor, json!({ (key): settings })).await?;
    }
    // No page shows the profiles of a check.
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } });
    let profiles = project
        .monitor_with_steps(monitor_type::PROFILES, steps)
        .await?;
    keep_as_before(&project, profiles, json!({ "profileMonitor": {} })).await?;

    let unreadable = UnreadableRows::that_nobody_reads_whole(&project.pool).await?;
    assert_eq!(repair_former_telemetry_queries(&project.pool).await?, 5);
    let of_alert = r#"SELECT "telemetryQuery" FROM "Alert" WHERE "monitorId" = $1"#;
    for (monitor, telemetry) in &expected {
        assert_eq!(&kept(&project, *monitor).await?.0, telemetry);
        let alert: Value = sqlx::query_scalar(of_alert)
            .bind(monitor)
            .fetch_one(&project.pool)
            .await?;
        assert_eq!(&alert, telemetry);
    }
    let of_profiles: Option<Value> = sqlx::query_scalar(of_alert)
        .bind(profiles)
        .fetch_one(&project.pool)
        .await?;
    assert_eq!(of_profiles, None);
    assert_eq!(repair_former_telemetry_queries(&project.pool).await?, 0);
    assert_eq!(unreadable.lost(&project.pool).await?, Vec::<String>::new());
    Ok(())
}
