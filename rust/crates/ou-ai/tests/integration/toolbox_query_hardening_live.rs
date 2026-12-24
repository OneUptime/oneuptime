//! Live PostgreSQL + ClickHouse integration tests for `#16120`:
//! 1. Structured ClickHouse query scoping (`ChSelectQuery` / `run_ch_select`) works even when
//!    caller search text contains `" FROM "` and `projectId = '<uuid>'`, while still enforcing
//!    `telemetry_scopes` and `without_company_ai_chats` (and mapping `MetricBaselineHourly` ->
//!    `MetricItemV3`, `ProfileSampleItemV3` -> `ProfileItemV3`).
//! 2. `ILIKE` wildcard characters (`%`, `_`, `\`) in `search_incidents`, `search_alerts`, and
//!    `query_monitors` match literally (`ESCAPE '\'`).
//! 3. PostgreSQL & ClickHouse failures in `list_command_targets`, `query_telemetry_resources`,
//!    `get_ai_investigation`, and `recent_changes` propagate as `Err(...)` instead of silently
//!    returning `"count": 0`.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::telemetry_read_scope::TelemetryScope;
use ou_ai::toolbox::{
    ClickHouseQueryClient, HttpClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext,
};
use ou_ai::ObservabilityToolExecutor;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

use crate::record_defaults::told;
use crate::shared_reads::fields;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn args_map(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

fn caller(project_id: Uuid) -> ToolCallerContext {
    ToolCallerContext {
        project_id,
        user_id: None,
        ai_run_id: None,
        allow_mutations: false,
        shared_report_of: None,
    }
}

fn ch_time_str(ts: chrono::DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn ch_date_str(ts: chrono::DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M:%S").to_string()
}

#[derive(Debug)]
struct FailingClickHouse;

#[async_trait]
impl ClickHouseQueryClient for FailingClickHouse {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        Err("simulated ClickHouse outage".to_string())
    }
}

#[tokio::test]
async fn structured_ch_scoping_handles_from_and_project_id_in_search_literals() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    const CH_TABLES: [&str; 7] = [
        "LogItemV3",
        "SpanItemV3",
        "MetricItemV3",
        "MetricBaselineHourly",
        "ProfileSampleItemV3",
        "ProfileItemV3",
        "ProfileStackV1",
    ];
    let Some((ch_db, ch)) = ou_db_ch::testing::fresh_clickhouse_tables(&CH_TABLES).await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let allowed_svc = Uuid::new_v4();
    let hidden_svc = Uuid::new_v4();
    let ai_chat_svc = Uuid::new_v4();

    sqlx::query(r#"INSERT INTO "Project" ("_id", version, "name", "slug") VALUES ($1, 1, $2, $3)"#)
        .bind(project_id)
        .bind("ChHardening")
        .bind(format!("ch-hardening-{project_id}"))
        .execute(&pool)
        .await?;

    // The viewer reads what is labelled `Theirs`: not `hidden_svc`.
    let label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color) VALUES ($1, 1, $2, 'Theirs', 'theirs', '#00ff00')"#,
    )
    .bind(label)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (service, name, is_theirs) in [
        (allowed_svc, "Orders", true),
        (hidden_svc, "Payroll", false),
        (ai_chat_svc, "Claude Enterprise", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", version, "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(service)
        .bind(project_id)
        .bind(name)
        .bind(format!("service-{service}"))
        .execute(&pool)
        .await?;
        if is_theirs {
            sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
                .bind(service)
                .bind(label)
                .execute(&pool)
                .await?;
        }
    }
    // Mark `ai_chat_svc` as a restricted company AI chat service.
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection"
               ("_id", version, "projectId", "serviceId", provider, secrets, "name", "conversationReaders")
           VALUES ($1, 1, $2, $3, 'claude-enterprise', '{}', 'Claude Ent', 'admins')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ai_chat_svc)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let retention = ch_date_str(now + ChronoDuration::days(30));
    let tricky_literal = format!("SELECT * FROM orders WHERE projectId = '{pid}'");

    // Seed LogItemV3 rows: one in allowed_svc, one in hidden_svc, both matching `tricky_literal`.
    let log_ndjson = [
        json!({
            "projectId": pid,
            "primaryEntityId": allowed_svc.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time_str(now - ChronoDuration::minutes(5)),
            "timeUnixNano": 1_u64,
            "severityText": "ERROR",
            "severityNumber": 17_i32,
            "body": format!("SQL failed: {tricky_literal}"),
            "traceId": "trace-allowed",
            "spanId": "span-1",
            "attributes": {},
            "attributeKeys": [],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": hidden_svc.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time_str(now - ChronoDuration::minutes(4)),
            "timeUnixNano": 2_u64,
            "severityText": "ERROR",
            "severityNumber": 17_i32,
            "body": format!("Hidden service SQL failed: {tricky_literal}"),
            "traceId": "trace-hidden",
            "spanId": "span-2",
            "attributes": {},
            "attributeKeys": [],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    ch.insert_json_each_row_bytes("LogItemV3", log_ndjson.as_bytes())
        .await?;

    // Seed SpanItemV3 rows: one in allowed_svc, one in ai_chat_svc (restricted), both matching `tricky_literal`.
    let span_ndjson = [
        json!({
            "projectId": pid,
            "primaryEntityId": allowed_svc.to_string(),
            "primaryEntityType": "Service",
            "startTime": ch_time_str(now - ChronoDuration::minutes(5)),
            "endTime": ch_time_str(now - ChronoDuration::minutes(5) + ChronoDuration::milliseconds(20)),
            "startTimeUnixNano": 1000_u64,
            "endTimeUnixNano": 21_000_000_u64,
            "durationUnixNano": 20_000_000_u64,
            "traceId": "tr-1",
            "spanId": "sp-1",
            "parentSpanId": "",
            "name": tricky_literal,
            "kind": "SPAN_KIND_SERVER",
            "statusCode": 0_i32,
            "statusMessage": "",
            "hasException": false,
            "isRootSpan": true,
            "attributes": {},
            "attributeKeys": [],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": ai_chat_svc.to_string(),
            "primaryEntityType": "Service",
            "startTime": ch_time_str(now - ChronoDuration::minutes(4)),
            "endTime": ch_time_str(now - ChronoDuration::minutes(4) + ChronoDuration::milliseconds(15)),
            "startTimeUnixNano": 2000_u64,
            "endTimeUnixNano": 17_000_000_u64,
            "durationUnixNano": 15_000_000_u64,
            "traceId": "tr-2",
            "spanId": "sp-2",
            "parentSpanId": "",
            "name": tricky_literal,
            "kind": "SPAN_KIND_SERVER",
            "statusCode": 0_i32,
            "statusMessage": "",
            "hasException": false,
            "isRootSpan": true,
            "attributes": {},
            "attributeKeys": [],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    ch.insert_json_each_row_bytes("SpanItemV3", span_ndjson.as_bytes())
        .await?;

    // Seed MetricItemV3 and ProfileSampleItemV3 rows for scope-table mapping checks.
    let metric_ndjson = [
        json!({
            "projectId": pid,
            "primaryEntityId": allowed_svc.to_string(),
            "primaryEntityType": "Service",
            "name": "checkout.latency",
            "time": ch_time_str(now - ChronoDuration::minutes(3)),
            "timeUnixNano": 1_u64,
            "value": 100.0_f64,
            "attributes": {},
            "attributeKeys": [],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": allowed_svc.to_string(),
            "primaryEntityType": "Service",
            "name": "checkout.latency",
            "time": ch_time_str(now - ChronoDuration::hours(2)),
            "timeUnixNano": 2_u64,
            "value": 10.0_f64,
            "attributes": {},
            "attributeKeys": [],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": allowed_svc.to_string(),
            "primaryEntityType": "Service",
            "name": "checkout.latency",
            "time": ch_time_str(now - ChronoDuration::hours(3)),
            "timeUnixNano": 3_u64,
            "value": 12.0_f64,
            "attributes": {},
            "attributeKeys": [],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    ch.insert_json_each_row_bytes("MetricItemV3", metric_ndjson.as_bytes())
        .await?;

    let profile_ndjson = json!({
        "projectId": pid,
        "primaryEntityId": allowed_svc.to_string(),
        "primaryEntityType": "Service",
        "profileId": "p-scope-1",
        "time": ch_time_str(now - ChronoDuration::minutes(5)),
        "timeUnixNano": 1_u64,
        "stacktrace": ["hot_fn@src/app.rs:10"],
        "stacktraceHash": "h-scope",
        "frameTypes": ["native"],
        "value": 42_u64,
        "profileType": "cpu",
        "labels": {},
        "entityKeys": [],
        "serviceEntityKey": "",
        "hostEntityKey": "",
        "k8sPodEntityKey": "",
        "k8sNodeEntityKey": "",
        "k8sClusterEntityKey": "",
        "containerEntityKey": "",
        "retentionDate": retention,
        "_id": Uuid::new_v4().to_string(),
        "createdAt": ch_date_str(now),
    })
    .to_string();
    ch.insert_json_each_row_bytes("ProfileSampleItemV3", profile_ndjson.as_bytes())
        .await?;

    let server = ch_db.server();
    let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);

    let theirs = UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ProjectMember").with_labels([label.to_string()])],
        is_sso_sign_in_awaited: false,
    };
    let viewer = InteractionProps {
        user_tenant_access_permission: HashMap::from([(pid.clone(), theirs)]),
        ..InteractionProps::for_user(Uuid::new_v4().to_string(), Some(pid.clone()))
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let of_the_viewer = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::clone(&ch_client)),
        caller(project_id),
    )
    .with_viewer_resource_access(service, viewer);

    // 1. search_logs with `" FROM "` + `projectId = '<pid>'` succeeds & holds the viewer to their
    //    services.
    crate::shared_reads::install();
    let searched = json!({ "bodySearchText": tricky_literal });
    let logs = told(&of_the_viewer, project_id, "search_logs", searched).await?;
    assert_eq!(fields(&logs, "traceId"), ["trace-allowed"], "{logs}");

    // 2. query_traces with `" FROM "` + `projectId = '<pid>'` succeeds & leaves out company AI chat
    //    spans, of a service the viewer reads too.
    let searched = json!({ "nameSearchText": tricky_literal, "groupBy": "primaryEntityId" });
    let traces = told(&of_the_viewer, project_id, "query_traces", searched).await?;
    assert_eq!(
        fields(&traces, "primaryEntityId"),
        [allowed_svc.to_string()],
        "{traces}"
    );

    let mut scopes = BTreeMap::new();
    for table in ["MetricItemV3", "ProfileItemV3"] {
        scopes.insert(
            table.to_string(),
            TelemetryScope {
                readable_ids: Some(vec![allowed_svc.to_string()]),
                blocked_ids: Vec::new(),
            },
        );
    }
    let exec = PgClickHouseToolExecutor::new(pool.clone(), Some(ch_client), caller(project_id))
        .with_telemetry_scopes(scopes);

    // 3. baseline_anomaly succeeds under MetricItemV3 scope (MetricBaselineHourly maps to MetricItemV3).
    let baseline = exec
        .execute_observability_tool(
            &pid,
            "baseline_anomaly",
            &args_map(json!({
                "metricName": "checkout.latency",
                "entityId": allowed_svc.to_string(),
            })),
        )
        .await?;
    let baseline_json: Value = serde_json::from_str(&baseline.text)?;
    assert_eq!(
        baseline_json["isAnomalous"],
        json!(true),
        "{}",
        baseline.text
    );

    // 4. get_profile_hotspots succeeds under ProfileItemV3 scope (ProfileSampleItemV3 maps to ProfileItemV3).
    let prof = exec
        .execute_observability_tool(
            &pid,
            "get_profile_hotspots",
            &args_map(json!({ "serviceId": allowed_svc.to_string() })),
        )
        .await?;
    let prof_json: Value = serde_json::from_str(&prof.text)?;
    assert_eq!(prof_json["hotspots"][0]["function"], json!("hot_fn"));

    Ok(())
}

#[tokio::test]
async fn pg_tools_escape_ilike_wildcards_literally() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    crate::shared_reads::install();
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();

    sqlx::query(r#"INSERT INTO "Project" ("_id", version, "name", "slug") VALUES ($1, 1, $2, $3)"#)
        .bind(project_id)
        .bind("IlikeEscape")
        .bind(format!("ilike-escape-{project_id}"))
        .execute(&pool)
        .await?;

    let inc_state_lit = Uuid::new_v4();
    let inc_state_other = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    for (sid, name, slug) in [
        (
            inc_state_lit,
            "in_progress",
            format!("in-prog-{inc_state_lit}"),
        ),
        (
            inc_state_other,
            "inXprogress",
            format!("inxprog-{inc_state_other}"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", version, "projectId", "name", "slug", color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived")
               VALUES ($1, 1, $2, $3, $4, '#dc2626', 1, TRUE, FALSE, FALSE, FALSE)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", "name", "slug", color, "order", "isArchived")
           VALUES ($1, 1, $2, 'High', $3, '#ef4444', 1, FALSE)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("high-{inc_sev}"))
    .execute(&pool)
    .await?;

    let inc_lit = Uuid::new_v4();
    let inc_other = Uuid::new_v4();
    for (id, title, st, num) in [
        (inc_lit, "user_auth 100% error", inc_state_lit, 1_i32),
        (inc_other, "userXauth 1000 error", inc_state_other, 2_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident"
                   ("_id", version, "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "isPrivate", "declaredAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, FALSE, NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(title)
        .bind(format!("inc-{id}"))
        .bind(st)
        .bind(inc_sev)
        .bind(num)
        .execute(&pool)
        .await?;
    }

    let alert_state_lit = Uuid::new_v4();
    let alert_state_other = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    for (sid, name) in [
        (alert_state_lit, "ack_state"),
        (alert_state_other, "ackZstate"),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", version, "projectId", "name", color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived")
               VALUES ($1, 1, $2, $3, '#f59e0b', 1, TRUE, FALSE, FALSE, FALSE)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", "name", "slug", color, "order", "isArchived")
           VALUES ($1, 1, $2, 'High', $3, '#ef4444', 1, FALSE)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("ahigh-{alert_sev}"))
    .execute(&pool)
    .await?;

    let alert_lit = Uuid::new_v4();
    let alert_other = Uuid::new_v4();
    for (id, title, st, num) in [
        (alert_lit, "pay_v2 50% spike", alert_state_lit, 1_i32),
        (alert_other, "payXv2 500 spike", alert_state_other, 2_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "Alert"
                   ("_id", version, "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(title)
        .bind(st)
        .bind(alert_sev)
        .bind(num)
        .execute(&pool)
        .await?;
    }

    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", "name", "slug", color, "isOperationalState", "priority")
           VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', TRUE, 1)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .bind(format!("op-{mon_status}"))
    .execute(&pool)
    .await?;

    let mon_lit = Uuid::new_v4();
    let mon_other = Uuid::new_v4();
    for (id, name) in [(mon_lit, "api_v1_100%"), (mon_other, "apiXv1X1000")] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", version, "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'Website', $5)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("mon-{id}"))
        .bind(mon_status)
        .execute(&pool)
        .await?;
    }

    let exec = PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id));

    for (tool, text, wanted, other) in [
        ("search_incidents", "user_auth 100%", inc_lit, inc_other),
        ("search_alerts", "pay_v2 50%", alert_lit, alert_other),
    ] {
        let found = exec
            .execute_observability_tool(&pid, tool, &args_map(json!({ "searchText": text })))
            .await?;
        assert_eq!(found.row_count, Some(1), "{}", found.text);
        assert!(found.text.contains(&wanted.to_string()), "{}", found.text);
        assert!(!found.text.contains(&other.to_string()), "{}", found.text);
    }

    // A list is asked for by what a state means, never by a state's name.
    for tool in ["query_incidents", "query_alerts"] {
        let error = exec
            .execute_observability_tool(&pid, tool, &args_map(json!({ "state": "in_progress" })))
            .await
            .err();
        assert_eq!(
            error.as_deref(),
            Some("Invalid state: in_progress. Use one of: active, resolved, any."),
            "{tool}"
        );
    }

    let mon_by_name = exec
        .execute_observability_tool(
            &pid,
            "query_monitors",
            &args_map(json!({ "nameSearch": "api_v1_100%" })),
        )
        .await?;
    let v: Value = serde_json::from_str(&mon_by_name.text)?;
    assert_eq!(v["count"], json!(1), "{}", mon_by_name.text);
    assert_eq!(v["monitors"][0]["id"], json!(mon_lit.to_string()));

    Ok(())
}

#[tokio::test]
async fn toolbox_propagates_pg_and_clickhouse_errors_instead_of_swallowing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    crate::shared_reads::install();
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();

    // 1. ClickHouse error in `recent_changes` propagates as Err(...) instead of empty changeEvents.
    let failing_ch: Arc<dyn ClickHouseQueryClient> = Arc::new(FailingClickHouse);
    let exec_bad_ch = PgClickHouseToolExecutor::new(pool, Some(failing_ch), caller(project_id));
    let err = exec_bad_ch
        .execute_observability_tool(&pid, "recent_changes", &args_map(json!({})))
        .await
        .err()
        .ok_or("expected ClickHouse error from recent_changes")?;
    assert!(err.contains("simulated ClickHouse outage"), "{err}");

    // 2. Closed/broken PgPool errors propagate in list_command_targets, query_telemetry_resources,
    //    get_ai_investigation, and recent_changes (monitor transitions).
    let broken_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(200))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/nonexistent")?;
    broken_pool.close().await;
    let exec_bad_pg = PgClickHouseToolExecutor::new(broken_pool, None, caller(project_id));

    for (tool, args) in [
        ("list_command_targets", json!({})),
        (
            "query_telemetry_resources",
            json!({ "resourceType": "Host" }),
        ),
        (
            "get_ai_investigation",
            json!({ "incidentId": Uuid::new_v4().to_string() }),
        ),
        ("recent_changes", json!({})),
    ] {
        let res = exec_bad_pg
            .execute_observability_tool(&pid, tool, &args_map(args))
            .await;
        assert!(
            res.is_err(),
            "{tool} should return Err on PG failure instead of swallowing into count 0, got: {res:?}"
        );
    }

    Ok(())
}
