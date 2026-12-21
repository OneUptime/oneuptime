//! OneUptime AI's telemetry tools on a ClickHouse holding the baseline schema (#15103): each
//! reads the columns its table has, and a read of spans leaves out the company AI tools' chats,
//! the spans of a Claude Enterprise or Microsoft 365 Copilot connection's service, unless the
//! tools run for someone who may read them (`LlmConversationPrivacy`).

use chrono::{DateTime, Duration, Utc};
use ou_ai::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use ou_ai::{
    ClickHouseQueryClient, HttpClickHouseQueryClient, PgClickHouseToolExecutor,
    ProjectScopedToolExecutor, ToolCallerContext,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

/// The tables the tools read.
const TABLES: [&str; 11] = [
    "SpanItemV3",
    "ExceptionItemV3",
    "RumSessionV1",
    "LogItemV3",
    "MetricItemV3",
    "MetricBaselineHourly",
    "ProfileItemV3",
    "ProfileSampleItemV3",
    "SecurityEventItemV1",
    "ChangeEventV1",
    "ThreatIntelIndicatorItemV1",
];

/// The trace of the checkout service, and the company AI tool's chat.
const CHECKOUT_TRACE: &str = "0af7651916cd43dd8448eb211c80319c";
const CHAT_TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn nanos(at: DateTime<Utc>) -> i64 {
    at.timestamp_nanos_opt().unwrap_or(0)
}

fn ndjson(rows: &[Value]) -> String {
    rows.iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// A row's own fields, every table's.
fn row(project: Uuid, entity: Uuid, fields: Value) -> Value {
    let mut row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": entity.to_string(),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    if let (Value::Object(row), Value::Object(fields)) = (&mut row, fields) {
        row.extend(fields);
    }
    row
}

fn span_with_attrs(
    project: Uuid,
    service: Uuid,
    trace: &str,
    name: &str,
    at: DateTime<Utc>,
    status_code: i32,
    extra_attrs: Map<String, Value>,
) -> Value {
    let end = at + Duration::milliseconds(40);
    let mut attrs = Map::new();
    attrs.insert("resource.host.name".to_string(), json!("app-1"));
    attrs.extend(extra_attrs);
    row(
        project,
        service,
        json!({
            "primaryEntityType": "OpenTelemetry",
            "startTime": ch_time(at),
            "endTime": ch_time(end),
            "startTimeUnixNano": nanos(at),
            "endTimeUnixNano": nanos(end),
            "durationUnixNano": 40_000_000,
            "traceId": trace,
            "spanId": format!("{:016x}", nanos(at)),
            "parentSpanId": Value::Null,
            "statusCode": status_code,
            "statusMessage": "",
            "name": name,
            "kind": "SPAN_KIND_SERVER",
            "hasException": status_code == 2,
            "isRootSpan": true,
            "events": "[]",
            "links": "[]",
            "attributes": attrs,
            "entityKeys": [],
        }),
    )
}

fn metric(project: Uuid, service: Uuid, name: &str, at: DateTime<Utc>) -> Value {
    row(
        project,
        service,
        json!({ "name": name, "time": ch_time(at), "timeUnixNano": nanos(at), "value": 12.5 }),
    )
}

async fn seed_service(pool: &PgPool, project: Uuid, name: &str) -> AnyResult<Uuid> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, $2, $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(format!("{name}-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?)
}

fn caller(project: Uuid) -> ToolCallerContext {
    ToolCallerContext {
        project_id: project,
        user_id: None,
        ai_run_id: None,
        allow_mutations: false,
        allowed_label_ids: Vec::new(),
        shared_report_of: None,
    }
}

/// What `tool` answers `arguments` with, as JSON: it must run.
async fn answer(
    tools: &dyn ObservabilityToolExecutor,
    project: Uuid,
    tool: &str,
    arguments: Value,
) -> AnyResult<Value> {
    let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
    let outcome: ToolExecutionOutcome = tools
        .execute_observability_tool(&project.to_string(), tool, &arguments)
        .await
        .map_err(|error| format!("{tool}: {error}"))?;
    if !outcome.success {
        return Err(format!("{tool}: {outcome:?}").into());
    }
    Ok(serde_json::from_str(&outcome.text)?)
}

/// The span names a `query_traces` answer lists.
fn names(answer: &Value, key: &str) -> Vec<String> {
    let mut names: Vec<String> = answer[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["name"].as_str().map(str::to_string))
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn the_telemetry_tools_read_the_baselines_columns_and_leave_the_company_ai_chats_out(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Telemetry', $1) RETURNING "_id""#,
    )
    .bind(format!("telemetry-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let checkout = seed_service(&pool, project, "checkout").await?;
    let assistant = seed_service(&pool, project, "assistant").await?;
    let host_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'app-1', 'app-1', 'app-1') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    // The company AI tool's chats are kept under its connection's service, for admins alone.
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection" (version, "projectId", name, provider, secrets,
               "serviceId", "conversationReaders")
           VALUES (1, $1, 'Claude', 'claude-enterprise', '{}', $2, 'admins')"#,
    )
    .bind(project)
    .bind(assistant)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let at = now - Duration::minutes(10);
    let mut checkout_flag_attrs = Map::new();
    checkout_flag_attrs.insert("feature_flag.key".to_string(), json!("checkout_v2"));
    checkout_flag_attrs.insert("feature_flag.variant".to_string(), json!("treatment"));
    let mut chat_flag_attrs = Map::new();
    chat_flag_attrs.insert("feature_flag.key".to_string(), json!("chat_only_flag"));
    chat_flag_attrs.insert("feature_flag.variant".to_string(), json!("beta"));
    clickhouse
        .insert_json_each_row_bytes(
            "SpanItemV3",
            ndjson(&[
                span_with_attrs(
                    project,
                    checkout,
                    CHECKOUT_TRACE,
                    "GET /checkout",
                    at,
                    2,
                    checkout_flag_attrs,
                ),
                span_with_attrs(
                    project,
                    assistant,
                    CHAT_TRACE,
                    "chat: what is the refund policy",
                    at,
                    2,
                    chat_flag_attrs,
                ),
            ])
            .as_bytes(),
        )
        .await?;
    clickhouse
        .insert_json_each_row_bytes(
            "LogItemV3",
            ndjson(&[row(
                project,
                checkout,
                json!({
                    "time": ch_time(at),
                    "timeUnixNano": nanos(at),
                    "severityText": "Error",
                    "severityNumber": 17,
                    "body": "pool exhausted",
                    "traceId": CHECKOUT_TRACE,
                    "attributes": {},
                    "entityKeys": [],
                }),
            )])
            .as_bytes(),
        )
        .await?;
    clickhouse
        .insert_json_each_row_bytes(
            "MetricItemV3",
            ndjson(&[
                metric(project, checkout, "http.server.duration", at),
                metric(project, checkout, "container.cpu.usage", at),
                metric(project, checkout, "network.transceiver.rx_power", at),
                metric(project, checkout, "web.vital.lcp", at),
            ])
            .as_bytes(),
        )
        .await?;
    clickhouse
        .insert_json_each_row_bytes(
            "ProfileItemV3",
            ndjson(&[row(
                project,
                checkout,
                json!({
                    "profileId": "profile-1",
                    "startTime": ch_time(at),
                    "endTime": ch_time(at + Duration::seconds(10)),
                    "startTimeUnixNano": nanos(at),
                    "endTimeUnixNano": nanos(at + Duration::seconds(10)),
                    "durationNano": 10_000_000_000_u64,
                    "profileType": "cpu",
                    "unit": "nanoseconds",
                    "sampleCount": 40,
                    "attributes": {},
                    "entityKeys": [],
                }),
            )])
            .as_bytes(),
        )
        .await?;
    clickhouse
        .insert_json_each_row_bytes(
            "SecurityEventItemV1",
            ndjson(&[row(
                project,
                checkout,
                json!({
                    "time": ch_time(at),
                    "className": "Authentication",
                    "severityName": "High",
                    "message": "five failed sign-ins",
                    "attributes": {},
                }),
            )])
            .as_bytes(),
        )
        .await?;
    let change = Uuid::new_v4();
    let mut change_row = row(
        project,
        checkout,
        json!({
            "time": ch_time(at),
            "eventType": "Deployment",
            "title": "checkout 2.4.1",
            "description": "a new release",
            "attributes": {},
        }),
    );
    change_row["_id"] = json!(change.to_string());
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", ndjson(&[change_row]).as_bytes())
        .await?;
    let mut indicator = row(
        project,
        checkout,
        json!({
            "feedId": "feed-1",
            "feedName": "Abuse feed",
            "stixId": "indicator--1",
            "indicatorType": "ipv4-addr",
            "indicatorValue": "203.0.113.7",
            "indicatorName": "scanner",
            "confidence": 80,
        }),
    );
    if let Value::Object(indicator) = &mut indicator {
        indicator.remove("primaryEntityId");
    }
    clickhouse
        .insert_json_each_row_bytes(
            "ThreatIntelIndicatorItemV1",
            ndjson(&[indicator]).as_bytes(),
        )
        .await?;

    let server = ch_db.server();
    let reads: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);
    let tools =
        PgClickHouseToolExecutor::new(pool.clone(), Some(Arc::clone(&reads)), caller(project));

    // Every telemetry tool runs on the baseline's columns, and finds what was written.
    let checkout_id = checkout.to_string();
    let logs = answer(&tools, project, "search_logs", json!({})).await?;
    assert_eq!(logs["count"], json!(1), "{logs}");
    assert_eq!(logs["logs"][0]["serviceId"], json!(checkout_id));
    let logs = answer(
        &tools,
        project,
        "search_logs",
        json!({ "serviceId": checkout_id }),
    )
    .await?;
    assert_eq!(logs["count"], json!(1), "{logs}");
    let buckets = answer(
        &tools,
        project,
        "log_histogram",
        json!({ "serviceId": checkout_id }),
    )
    .await?;
    assert_eq!(buckets["count"], json!(1), "{buckets}");
    for (tool, arguments, key) in [
        (
            "query_metrics",
            json!({ "metricName": "http.server.duration", "serviceId": checkout_id }),
            "metrics",
        ),
        (
            "baseline_anomaly",
            json!({ "metricName": "http.server.duration" }),
            "observations",
        ),
        ("query_containers", json!({}), "containers"),
        ("query_network_transceivers", json!({}), "transceivers"),
        ("query_rum_web_vitals", json!({}), "webVitals"),
        ("get_profile_hotspots", json!({}), "profiles"),
        ("search_security_events", json!({}), "events"),
        ("security_event_summary", json!({}), "events"),
        (
            "lookup_threat_intel",
            json!({ "values": ["203.0.113.7"] }),
            "indicators",
        ),
    ] {
        let read = answer(&tools, project, tool, arguments).await?;
        assert_eq!(read["count"], json!(1), "{tool}: {read}");
        assert!(read[key].is_array(), "{tool}: {read}");
    }
    let changes = answer(&tools, project, "recent_changes", json!({})).await?;
    assert_eq!(
        changes["changeEvents"][0]["changeId"],
        json!(change.to_string())
    );
    assert_eq!(changes["changeEvents"][0]["title"], json!("checkout 2.4.1"));
    let details = answer(
        &tools,
        project,
        "get_change_details",
        json!({ "changeId": change.to_string() }),
    )
    .await?;
    assert_eq!(details["change"]["changeType"], json!("Deployment"));
    let indicators = answer(
        &tools,
        project,
        "lookup_threat_intel",
        json!({ "values": ["203.0.113.7"] }),
    )
    .await?;
    assert_eq!(indicators["indicators"][0]["source"], json!("Abuse feed"));

    // The spans: the company AI tool's chat is left out of every read of them...
    let traces = answer(&tools, project, "query_traces", json!({})).await?;
    assert_eq!(names(&traces, "traces"), vec!["GET /checkout"], "{traces}");
    assert_eq!(traces["traces"][0]["serviceId"], json!(checkout_id));
    let trace = answer(
        &tools,
        project,
        "get_trace",
        json!({ "traceId": CHECKOUT_TRACE }),
    )
    .await?;
    assert_eq!(trace["count"], json!(1), "{trace}");
    assert_eq!(trace["spans"][0]["serviceId"], json!(checkout_id));
    let chat = answer(
        &tools,
        project,
        "get_trace",
        json!({ "traceId": CHAT_TRACE }),
    )
    .await?;
    assert_eq!(chat["count"], json!(0), "{chat}");
    assert_eq!(chat["spans"], json!([]));
    let flag_impact = tools
        .execute_observability_tool(
            &project.to_string(),
            "query_feature_flag_impact",
            &Map::new(),
        )
        .await
        .map_err(|error| format!("query_feature_flag_impact: {error}"))?;
    assert!(flag_impact.success, "{flag_impact:?}");
    assert!(
        flag_impact.text.contains("checkout_v2")
            && flag_impact.text.contains("treatment")
            && flag_impact.text.contains("checkout"),
        "query_feature_flag_impact must read real feature flags (#15566): {}",
        flag_impact.text
    );
    assert!(
        !flag_impact.text.contains("chat_only_flag"),
        "query_feature_flag_impact must leave out company AI chat services: {}",
        flag_impact.text
    );
    let resource_traces = tools
        .execute_observability_tool(
            &project.to_string(),
            "query_resource_telemetry",
            &json!({
                "resourceType": "Host",
                "resourceId": host_id.to_string(),
                "signal": "traces",
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        )
        .await
        .map_err(|error| format!("query_resource_telemetry: {error}"))?;
    assert!(resource_traces.success, "{resource_traces:?}");
    assert!(
        resource_traces.text.contains("operation=GET /checkout"),
        "{}",
        resource_traces.text
    );
    assert!(
        !resource_traces
            .text
            .contains("chat: what is the refund policy"),
        "{}",
        resource_traces.text
    );
    // ... as Ask AI's and the investigations' tools leave it out ...
    let shared = ProjectScopedToolExecutor::new(pool.clone(), Some(Arc::clone(&reads)));
    let traces = answer(&shared, project, "query_traces", json!({})).await?;
    assert_eq!(names(&traces, "traces"), vec!["GET /checkout"], "{traces}");
    let chat = answer(
        &shared,
        project,
        "get_trace",
        json!({ "traceId": CHAT_TRACE }),
    )
    .await?;
    assert_eq!(chat["count"], json!(0), "{chat}");

    // ... and is read for someone who may read it, a project's owners and admins.
    let readers = shared
        .for_company_ai_chat_readers()
        .ok_or("the project's tools read the chats for their readers")?;
    let traces = answer(readers.as_ref(), project, "query_traces", json!({})).await?;
    assert_eq!(
        names(&traces, "traces"),
        vec!["GET /checkout", "chat: what is the refund policy"],
        "{traces}"
    );
    let chat = answer(
        readers.as_ref(),
        project,
        "get_trace",
        json!({ "traceId": CHAT_TRACE }),
    )
    .await?;
    assert_eq!(chat["count"], json!(1), "{chat}");
    assert_eq!(chat["spans"][0]["serviceId"], json!(assistant.to_string()));
    let reader_flags = readers
        .execute_observability_tool(
            &project.to_string(),
            "query_feature_flag_impact",
            &Map::new(),
        )
        .await
        .map_err(|error| format!("query_feature_flag_impact (readers): {error}"))?;
    assert!(reader_flags.success, "{reader_flags:?}");
    assert!(
        reader_flags.text.contains("checkout_v2") && reader_flags.text.contains("chat_only_flag"),
        "company AI chat readers see both flags: {}",
        reader_flags.text
    );

    // A connection that lets everyone read its chats leaves them in for everyone.
    sqlx::query(
        r#"UPDATE "LlmObservabilityConnection" SET "conversationReaders" = 'everyone' WHERE "projectId" = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let chat = answer(
        &tools,
        project,
        "get_trace",
        json!({ "traceId": CHAT_TRACE }),
    )
    .await?;
    assert_eq!(chat["count"], json!(1), "{chat}");
    Ok(())
}
