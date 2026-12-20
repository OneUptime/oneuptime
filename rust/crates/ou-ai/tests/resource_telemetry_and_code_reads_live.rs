//! Live PostgreSQL + ClickHouse + mock GitLab HTTP effect tests for:
//! - `query_resource_telemetry` (`#15774`, `#15634`): scoped metrics discovery/trends/summary,
//!   host auto-splitting (`system.cpu.utilization` by `state`), Azure Service Bus `Sum` default,
//!   database secondary memberships (`DatabaseServerEndpoint` + `memberEntityKeys`), log severity
//!   volume (never raw bodies), trace summaries (`rootOnly`), and strict resource isolation;
//! - `search_code`, `read_code_file`, and `find_code_for_exception` (`#15686`, `#15634`):
//!   real repository tree search, numbered & redacted code file reads, and stack-trace-to-code
//!   resolution through `PgClickHouseToolExecutor` and `ou_ai::code_reads`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::RawQuery;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_task::RepositoryReaders;
use ou_ai::{
    ClickHouseQueryClient, HttpClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext,
};
use ou_code_host::hosts::http::UnguardedTransportForTests;
use ou_db_ch::{compute_entity_key, key_for_host};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CH_TABLES: [&str; 3] = ["MetricItemV3", "LogItemV3", "SpanItemV3"];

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

fn base_row(project: Uuid, entity: Uuid, fields: Value) -> Value {
    let mut row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": entity.to_string(),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": Utc::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    if let (Value::Object(map), Value::Object(extra)) = (&mut row, fields) {
        map.extend(extra);
    }
    row
}

fn args_map(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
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

async fn seed_project(pool: &PgPool, name: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, $1, $2) RETURNING "_id""#,
    )
    .bind(name)
    .bind(format!(
        "{}-{}",
        name.to_lowercase(),
        Uuid::new_v4().simple()
    ))
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn query_resource_telemetry_strictly_scopes_metrics_logs_and_traces_per_resource(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&CH_TABLES).await?);

    let project = seed_project(&pool, "ResTelemetry").await?;
    let host_a: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'web-1', 'web-1', 'web-1.prod') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let host_b: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'web-2', 'web-2', 'web-2.prod') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let host_unidentified: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'orphan', 'orphan', '') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;

    // DatabaseServer with a secondary endpoint AND a workload pod memberEntityKey.
    let db_pod_member_key = "a1b2c3d4e5f60718";
    let db_orders: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DatabaseServer" (version, "projectId", name, slug, "databaseIdentifier", "dbSystem", "memberEntityKeys")
           VALUES (1, $1, 'orders-pg', 'orders-pg', 'orders-pg-1', 'postgresql', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!([db_pod_member_key]))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServerEndpoint" (version, "projectId", "databaseServerId", endpoint, "isPrimary")
           VALUES (1, $1, $2, 'orders-pg.internal:5432', true)"#,
    )
    .bind(project)
    .bind(db_orders)
    .execute(&pool)
    .await?;

    // CloudResource: Azure Service Bus Namespace (discovered from cloud monitoring).
    let azure_ns_id =
        "/subscriptions/sub-1/resourceGroups/shop/providers/Microsoft.ServiceBus/namespaces/orders";
    let cloud_ns: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" (
               version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind",
               "cloudPlatform", "telemetryAttributes"
           )
           VALUES (1, $1, 'orders-sb', 'orders-sb', $2, 'resource', 'azure', $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(azure_ns_id)
    .bind(json!({ "azuremonitor.resource_id": azure_ns_id }))
    .fetch_one(&pool)
    .await?;

    // NetworkDevice for device-scoped logs (`networkDevice.id`).
    let net_dev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" (version, "projectId", name, slug, hostname)
           VALUES (1, $1, 'core-sw-1', 'core-sw-1', 'core-sw-1.local') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;

    let now = Utc::now();
    let t1 = now - Duration::minutes(20);
    let t2 = now - Duration::minutes(10);
    let pid_str = project.to_string();
    let host_a_key = key_for_host(&pid_str, "web-1.prod");
    let host_b_key = key_for_host(&pid_str, "web-2.prod");
    let db_endpoint_key = {
        let mut attrs = BTreeMap::new();
        attrs.insert("server.address", "orders-pg.internal");
        attrs.insert("server.port", "5432");
        compute_entity_key(&pid_str, "database.server", &attrs)
    };
    let unrelated_service = Uuid::new_v4();

    // Seed MetricItemV3 rows across host_a, host_b, db_orders (via memberEntityKeys), and cloud_ns.
    ch.insert_json_each_row_bytes(
        "MetricItemV3",
        ndjson(&[
            // host_a CPU utilization split by state (user vs idle)
            base_row(
                project,
                host_a,
                json!({
                    "name": "system.cpu.utilization",
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "value": 0.72,
                    "attributes": { "state": "user", "resource.host.name": "web-1.prod" },
                    "entityKeys": [host_a_key],
                }),
            ),
            base_row(
                project,
                host_a,
                json!({
                    "name": "system.cpu.utilization",
                    "time": ch_time(t2),
                    "timeUnixNano": nanos(t2),
                    "value": 0.85,
                    "attributes": { "state": "user", "resource.host.name": "web-1.prod" },
                    "entityKeys": [host_a_key],
                }),
            ),
            base_row(
                project,
                host_a,
                json!({
                    "name": "system.cpu.utilization",
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "value": 0.28,
                    "attributes": { "state": "idle", "resource.host.name": "web-1.prod" },
                    "entityKeys": [host_a_key],
                }),
            ),
            base_row(
                project,
                host_a,
                json!({
                    "name": "system.cpu.utilization",
                    "time": ch_time(t2),
                    "timeUnixNano": nanos(t2),
                    "value": 0.15,
                    "attributes": { "state": "idle", "resource.host.name": "web-1.prod" },
                    "entityKeys": [host_a_key],
                }),
            ),
            // host_b ONLY metric (must NEVER leak into host_a discovery!)
            base_row(
                project,
                host_b,
                json!({
                    "name": "host_b.only.metric",
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "value": 99.0,
                    "attributes": { "resource.host.name": "web-2.prod" },
                    "entityKeys": [host_b_key],
                }),
            ),
            // db_orders pod metric carried ONLY via secondary memberEntityKeys
            base_row(
                project,
                unrelated_service,
                json!({
                    "name": "db.pod.connections",
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "value": 42.0,
                    "attributes": {},
                    "entityKeys": [db_pod_member_key],
                }),
            ),
            // Azure Service Bus Namespace reporting once per queue -> must default to Sum (10 + 25 = 35)
            base_row(
                project,
                unrelated_service,
                json!({
                    "name": "azure_incomingmessages_total",
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "value": 10.0,
                    "attributes": { "azuremonitor.resource_id": azure_ns_id, "entity_name": "queue-a" },
                    "entityKeys": [],
                }),
            ),
            base_row(
                project,
                unrelated_service,
                json!({
                    "name": "azure_incomingmessages_total",
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "value": 25.0,
                    "attributes": { "azuremonitor.resource_id": azure_ns_id, "entity_name": "queue-b" },
                    "entityKeys": [],
                }),
            ),
        ])
        .as_bytes(),
    )
    .await?;

    // Seed LogItemV3 rows for host_a, host_b, and net_dev.
    ch.insert_json_each_row_bytes(
        "LogItemV3",
        ndjson(&[
            base_row(
                project,
                host_a,
                json!({
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "severityText": "Error",
                    "severityNumber": 17,
                    "body": "SECRET_RAW_BODY_HOST_A_MUST_NEVER_APPEAR",
                    "attributes": { "resource.host.name": "web-1.prod" },
                    "entityKeys": [host_a_key],
                }),
            ),
            base_row(
                project,
                host_b,
                json!({
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "severityText": "Fatal",
                    "severityNumber": 21,
                    "body": "host b crash",
                    "attributes": { "resource.host.name": "web-2.prod" },
                    "entityKeys": [host_b_key],
                }),
            ),
            base_row(
                project,
                unrelated_service,
                json!({
                    "time": ch_time(t1),
                    "timeUnixNano": nanos(t1),
                    "severityText": "Warning",
                    "severityNumber": 13,
                    "body": "interface flap secret",
                    "attributes": { "networkDevice.id": net_dev.to_string() },
                    "entityKeys": [],
                }),
            ),
        ])
        .as_bytes(),
    )
    .await?;

    // Seed SpanItemV3 rows: root + child span on host_a, unrelated span on host_b, and a DB call
    // matched via secondary DatabaseServerEndpoint entity key.
    ch.insert_json_each_row_bytes(
        "SpanItemV3",
        ndjson(&[
            base_row(
                project,
                host_a,
                json!({
                    "primaryEntityType": "OpenTelemetry",
                    "startTime": ch_time(t1),
                    "endTime": ch_time(t1 + Duration::milliseconds(50)),
                    "startTimeUnixNano": nanos(t1),
                    "endTimeUnixNano": nanos(t1 + Duration::milliseconds(50)),
                    "durationUnixNano": 50_000_000,
                    "traceId": "0af7651916cd43dd8448eb211c80319c",
                    "spanId": "1111111111111111",
                    "parentSpanId": Value::Null,
                    "statusCode": 2,
                    "statusMessage": "boom",
                    "name": "POST /orders",
                    "kind": "SPAN_KIND_SERVER",
                    "hasException": false,
                    "isRootSpan": true,
                    "events": "[]",
                    "links": "[]",
                    "attributes": { "resource.host.name": "web-1.prod" },
                    "entityKeys": [host_a_key],
                }),
            ),
            base_row(
                project,
                host_a,
                json!({
                    "primaryEntityType": "OpenTelemetry",
                    "startTime": ch_time(t1),
                    "endTime": ch_time(t1 + Duration::milliseconds(15)),
                    "startTimeUnixNano": nanos(t1),
                    "endTimeUnixNano": nanos(t1 + Duration::milliseconds(15)),
                    "durationUnixNano": 15_000_000,
                    "traceId": "0af7651916cd43dd8448eb211c80319c",
                    "spanId": "2222222222222222",
                    "parentSpanId": "1111111111111111",
                    "statusCode": 1,
                    "statusMessage": "",
                    "name": "SELECT orders",
                    "kind": "SPAN_KIND_CLIENT",
                    "hasException": false,
                    "isRootSpan": false,
                    "events": "[]",
                    "links": "[]",
                    "attributes": { "resource.host.name": "web-1.prod" },
                    "entityKeys": [host_a_key, db_endpoint_key],
                }),
            ),
            base_row(
                project,
                host_b,
                json!({
                    "primaryEntityType": "OpenTelemetry",
                    "startTime": ch_time(t1),
                    "endTime": ch_time(t1 + Duration::milliseconds(20)),
                    "startTimeUnixNano": nanos(t1),
                    "endTimeUnixNano": nanos(t1 + Duration::milliseconds(20)),
                    "durationUnixNano": 20_000_000,
                    "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",
                    "spanId": "3333333333333333",
                    "parentSpanId": Value::Null,
                    "statusCode": 1,
                    "statusMessage": "",
                    "name": "GET /host-b-only",
                    "kind": "SPAN_KIND_SERVER",
                    "hasException": false,
                    "isRootSpan": true,
                    "events": "[]",
                    "links": "[]",
                    "attributes": { "resource.host.name": "web-2.prod" },
                    "entityKeys": [host_b_key],
                }),
            ),
        ])
        .as_bytes(),
    )
    .await?;

    let server = ch_db.server();
    let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);
    let executor = PgClickHouseToolExecutor::new(pool.clone(), Some(ch_client), caller(project));

    // 1. Metric discovery on host_a sees ONLY host_a's metrics (never host_b's or db's).
    let disc = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "Host",
                "resourceId": host_a.to_string(),
                "signal": "metrics",
            })),
        )
        .await?;
    assert!(
        disc.text.contains("metricName=system.cpu.utilization"),
        "{}",
        disc.text
    );
    assert!(!disc.text.contains("host_b.only.metric"), "{}", disc.text);
    assert!(!disc.text.contains("db.pod.connections"), "{}", disc.text);

    // 2. Host auto-splitting on system.cpu.utilization returns separate user & idle series,
    //    highest peak first (user peak 0.85 before idle peak 0.28).
    let cpu = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "Host",
                "resourceId": host_a.to_string(),
                "signal": "metrics",
                "metricName": "system.cpu.utilization",
            })),
        )
        .await?;
    let user_pos = cpu
        .text
        .find("series=state=user")
        .ok_or("missing user series")?;
    let idle_pos = cpu
        .text
        .find("series=state=idle")
        .ok_or("missing idle series")?;
    assert!(
        user_pos < idle_pos,
        "highest peak must come first:\n{}",
        cpu.text
    );
    assert!(
        cpu.text.contains("reported once per state"),
        "must explain auto-split:\n{}",
        cpu.text
    );

    // 3. DatabaseServer secondary memberships: sees both its pod metric (memberEntityKeys)
    //    and application DB span (DatabaseServerEndpoint entityKey)!
    let db_metrics = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "DatabaseServer",
                "resourceId": db_orders.to_string(),
                "signal": "metrics",
            })),
        )
        .await?;
    assert!(
        db_metrics.text.contains("metricName=db.pod.connections"),
        "{}",
        db_metrics.text
    );
    let db_traces = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "DatabaseServer",
                "resourceId": db_orders.to_string(),
                "signal": "traces",
            })),
        )
        .await?;
    assert!(
        db_traces.text.contains("operation=SELECT orders"),
        "{}",
        db_traces.text
    );
    assert!(
        !db_traces.text.contains("GET /host-b-only"),
        "{}",
        db_traces.text
    );

    // 4. Azure Service Bus Namespace defaults to Sum (10 + 25 = 35) in summary mode.
    let azure = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "CloudResource",
                "resourceId": cloud_ns.to_string(),
                "signal": "metrics",
                "metricName": "azure_incomingmessages_total",
                "mode": "summary",
            })),
        )
        .await?;
    assert!(azure.text.contains("value=35"), "{}", azure.text);
    assert!(azure.text.contains("Metric Sum; summary"), "{}", azure.text);
    assert!(
        azure.text.contains("Service Bus Namespace"),
        "{}",
        azure.text
    );

    // 5. Logs signal returns severity volume counts ONLY (never raw bodies) and isolates host_b.
    let logs = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "Host",
                "resourceId": host_a.to_string(),
                "signal": "logs",
            })),
        )
        .await?;
    assert!(
        logs.text.contains("\"severity\":\"Error\""),
        "{}",
        logs.text
    );
    assert!(
        !logs.text.contains("Fatal"),
        "host_b log leaked: {}",
        logs.text
    );
    assert!(
        !logs
            .text
            .contains("SECRET_RAW_BODY_HOST_A_MUST_NEVER_APPEAR"),
        "raw log body must never appear: {}",
        logs.text
    );

    // NetworkDevice logs use `networkDevice.id` attribute.
    let dev_logs = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "NetworkDevice",
                "resourceId": net_dev.to_string(),
                "signal": "logs",
            })),
        )
        .await?;
    assert!(
        dev_logs.text.contains("\"severity\":\"Warning\""),
        "{}",
        dev_logs.text
    );
    assert!(
        !dev_logs.text.contains("interface flap secret"),
        "{}",
        dev_logs.text
    );

    // 6. Traces signal honors rootOnly=true and isolates host_b.
    let root_traces = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "Host",
                "resourceId": host_a.to_string(),
                "signal": "traces",
                "rootOnly": true,
            })),
        )
        .await?;
    assert!(
        root_traces.text.contains("operation=POST /orders"),
        "{}",
        root_traces.text
    );
    assert!(
        root_traces.text.contains("errorSpanCount=1"),
        "{}",
        root_traces.text
    );
    assert!(
        !root_traces.text.contains("SELECT orders"),
        "child span leaked with rootOnly=true: {}",
        root_traces.text
    );
    assert!(
        !root_traces.text.contains("GET /host-b-only"),
        "{}",
        root_traces.text
    );

    // 7. Refusals: missing identifier fails closed; unknown resource fails closed.
    let err = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "Host",
                "resourceId": host_unidentified.to_string(),
                "signal": "metrics",
            })),
        )
        .await
        .err();
    assert_eq!(
        err.as_deref(),
        Some(
            "This resource has no telemetry identifier yet; its telemetry cannot be scoped safely."
        )
    );
    let missing = executor
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "Host",
                "resourceId": Uuid::new_v4().to_string(),
                "signal": "metrics",
            })),
        )
        .await
        .err();
    assert_eq!(
        missing.as_deref(),
        Some("Resource not found or you do not have access to it.")
    );

    // 8. Viewer RBAC enforcement: a viewer without Host read access sees "not found".
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mut no_host_viewer = InteractionProps::root();
    no_host_viewer.is_root = false;
    no_host_viewer.user_type = UserType::User;
    no_host_viewer.user_id = Some(Uuid::new_v4().to_string());
    no_host_viewer.tenant_id = Some(pid_str.clone());
    no_host_viewer.user_tenant_access_permission.insert(
        pid_str.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadMonitor")],
            is_sso_sign_in_awaited: false,
        },
    );
    let viewer_exec = executor.with_viewer_resource_access(service, no_host_viewer);
    let denied = viewer_exec
        .execute_observability_tool(
            &pid_str,
            "query_resource_telemetry",
            &args_map(json!({
                "resourceType": "Host",
                "resourceId": host_a.to_string(),
                "signal": "metrics",
            })),
        )
        .await
        .err();
    assert!(
        denied.is_some(),
        "viewer without Host read permission must be refused"
    );

    Ok(())
}

fn gitlab_token() -> String {
    ["glpat", "ou", "ai", "code", "9911"].join("-")
}

fn charge_rb_source() -> String {
    [
        "class Charge",
        "  # Database secret",
        "  password = hunter2hunter2",
        "  def total(items)",
        "    items.sum(&:cents)",
        "  end",
        "end",
        "",
    ]
    .join("\n")
}

async fn mock_gitlab(uri: Uri, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    if headers.get("private-token").and_then(|v| v.to_str().ok()) != Some(gitlab_token().as_str()) {
        return (StatusCode::UNAUTHORIZED, "401 Unauthorized").into_response();
    }
    let query = query.unwrap_or_default();
    let json_ok = |body: Value| {
        (
            StatusCode::OK,
            [("content-type", "application/json")],
            body.to_string(),
        )
            .into_response()
    };
    match uri.path() {
        "/api/v4/projects/202/repository/tree" if query.contains("ref=main") => json_ok(json!([
            { "type": "blob", "path": "app/billing/charge.rb" },
            { "type": "blob", "path": "app/billing/charge_very_long_fixture.rb" },
            { "type": "blob", "path": "README.md" },
        ])),
        "/api/v4/projects/202/repository/files/app%2Fbilling%2Fcharge.rb"
            if query.contains("ref=main") =>
        {
            json_ok(json!({
                "encoding": "base64",
                "content": base64::engine::general_purpose::STANDARD.encode(charge_rb_source()),
            }))
        }
        _ => (StatusCode::NOT_FOUND, "{\"message\":\"404 Not Found\"}").into_response(),
    }
}

#[tokio::test]
async fn code_read_tools_search_read_and_map_exceptions_through_toolbox_executor() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "CodeReads").await?;
    let pid_str = project.to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, Router::new().fallback(mock_gitlab)).await;
    });

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "code-reads-test-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let conn_id = Uuid::new_v4();
    let conn_row = args_map(json!({
        "_id": conn_id.to_string(),
        "projectId": pid_str,
        "provider": "GitLab",
        "hostUrl": host_url,
        "accountLogin": "oneuptime-bot",
        "credentials": json!({ "token": gitlab_token(), "username": "oneuptime-bot" }).to_string(),
        "isReachableFromServer": true,
    }));
    let conn_table = ou_db_pg::metadata::find_table("CodeRepositoryConnection")
        .ok_or("CodeRepositoryConnection table missing")?;
    service
        .create(conn_table, conn_row, &InteractionProps::root(), Vec::new())
        .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", version, "projectId", name, slug, "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId"
           )
           VALUES ($1, 1, $2, 'checkout', 'checkout', 'GitLab', 'acme', 'checkout', 'main', $3, $4, '202')"#,
    )
    .bind(repo_id)
    .bind(project)
    .bind(conn_id)
    .bind(format!("{host_url}/acme/checkout"))
    .execute(&pool)
    .await?;

    let service_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug)
           VALUES (1, $1, 'checkout', 'checkout') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;

    let exception_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", version, "projectId", "primaryEntityId", "exceptionType", message, "stackTrace",
               fingerprint, "occuranceCount", "firstSeenAt", "lastSeenAt"
           )
           VALUES ($1, 1, $2, $3, 'NoMethodError', 'charge failed for alice@example.com', $4, 'fp-1', 4, NOW(), NOW())"#,
    )
    .bind(exception_id)
    .bind(project)
    .bind(service_id)
    .bind("NoMethodError: nil\n    at total (/app/app/billing/charge.rb:5:12)")
    .execute(&pool)
    .await?;

    let readers = Arc::new(
        RepositoryReaders::new(Arc::clone(&service)).with_code_hosts(CodeHosts::new(
            Arc::clone(&service),
            Arc::new(UnguardedTransportForTests),
        )),
    );
    let executor = PgClickHouseToolExecutor::new(pool.clone(), None, caller(project))
        .with_code_readers(Arc::clone(&readers));

    // 1. search_code returns matching paths shortest-first.
    let searched = executor
        .execute_observability_tool(
            &pid_str,
            "search_code",
            &args_map(json!({ "query": "charge" })),
        )
        .await?;
    assert_eq!(
        searched.text,
        "- app/billing/charge.rb\n- app/billing/charge_very_long_fixture.rb"
    );
    assert_eq!(searched.row_count, Some(2));

    // 2. read_code_file returns numbered lines, redacts secrets, and appends the hidden-values note.
    let file = executor
        .execute_observability_tool(
            &pid_str,
            "read_code_file",
            &args_map(json!({
                "filePath": "app/billing/charge.rb",
                "startLine": 1,
                "endLine": 7,
            })),
        )
        .await?;
    assert!(
        file.text.contains("file: app/billing/charge.rb"),
        "{}",
        file.text
    );
    assert!(
        file.text.contains("repository: acme/checkout@main"),
        "{}",
        file.text
    );
    assert!(
        file.text.contains("3|   password = [redacted]"),
        "{}",
        file.text
    );
    assert!(!file.text.contains("hunter2hunter2"), "{}", file.text);
    assert!(
        file.text.contains(
            "values that look like secrets or personal data are hidden from you on line 3"
        ),
        "{}",
        file.text
    );

    // 3. find_code_for_exception resolves the repo, marks the frame openable, and redacts email PII.
    let mapped = executor
        .execute_observability_tool(
            &pid_str,
            "find_code_for_exception",
            &args_map(json!({ "exceptionId": exception_id.to_string() })),
        )
        .await?;
    assert!(
        mapped
            .text
            .contains("message=charge failed for [redacted-email]"),
        "{}",
        mapped.text
    );
    assert!(
        !mapped.text.contains("alice@example.com"),
        "{}",
        mapped.text
    );
    assert!(
        mapped.text.contains("resolvedRepository: acme/checkout"),
        "{}",
        mapped.text
    );
    assert!(
        mapped.text.contains(&format!("repositoryId: {repo_id}")),
        "{}",
        mapped.text
    );
    assert!(
        mapped
            .text
            .contains("file=app/billing/charge.rb | line=5 | function=total | isApplicationCode=true | openableWithReadCodeFile=true"),
        "{}",
        mapped.text
    );

    // 4. Caller visibility check via `ou_ai::code_reads::run`: a viewer without CodeRepository
    //    read permission gets an RBAC error on search_code rather than reading private code.
    let mut no_code_viewer = InteractionProps::root();
    no_code_viewer.is_root = false;
    no_code_viewer.user_type = UserType::User;
    no_code_viewer.user_id = Some(Uuid::new_v4().to_string());
    no_code_viewer.tenant_id = Some(pid_str.clone());
    no_code_viewer.user_tenant_access_permission.insert(
        pid_str.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadMonitor")],
            is_sso_sign_in_awaited: false,
        },
    );
    let refused = ou_ai::code_reads::run(
        Some(Arc::clone(&readers)),
        project,
        &no_code_viewer,
        "search_code",
        &args_map(json!({ "query": "charge" })),
    )
    .await
    .ok_or("search_code must be recognized by code_reads::run")?;
    assert!(
        refused.is_err(),
        "viewer without CodeRepository read permission must be refused: {refused:?}"
    );

    Ok(())
}
