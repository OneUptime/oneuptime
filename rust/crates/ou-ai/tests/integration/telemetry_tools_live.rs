//! OneUptime AI's telemetry tools on a ClickHouse holding the baseline schema (#15103): each
//! reads the columns its table has, and a read of spans leaves out the company AI tools' chats,
//! the spans of a Claude Enterprise or Microsoft 365 Copilot connection's service, unless the
//! tools run for someone who may read them (`LlmConversationPrivacy`).

use chrono::{DateTime, Duration, Utc};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::{
    ClickHouseQueryClient, HttpClickHouseQueryClient, PgClickHouseToolExecutor,
    ProjectScopedToolExecutor, ToolCallerContext,
};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use crate::record_defaults::told;
use crate::shared_reads::{fields, install};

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
    let told = told(tools, project, tool, arguments)
        .await
        .map_err(|error| format!("{tool}: {error}"))?;
    Ok(serde_json::from_str(&told)?)
}

/// The spans `query_traces` tells of, by their names.
async fn span_names(
    tools: &dyn ObservabilityToolExecutor,
    project: Uuid,
) -> AnyResult<Vec<String>> {
    let told = told(tools, project, "query_traces", json!({})).await?;
    let mut names: Vec<String> = fields(&told, "name")
        .into_iter()
        .map(str::to_string)
        .collect();
    names.sort();
    Ok(names)
}

/// What `get_trace` tells of `trace`.
async fn trace_of(
    tools: &dyn ObservabilityToolExecutor,
    project: Uuid,
    trace: &str,
) -> AnyResult<String> {
    Ok(told(tools, project, "get_trace", json!({ "traceId": trace })).await?)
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
    let docker_host: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost" (version, "projectId", name, slug, "hostIdentifier")
           VALUES (1, $1, 'app-1', 'app-1', 'app-1') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let shop: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RumApplication" (version, "projectId", name, slug, "appIdentifier")
           VALUES (1, $1, 'Shop', 'shop', 'shop') RETURNING "_id""#,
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
    let mut vital = metric(project, shop, "web_vital.lcp", at);
    vital["primaryEntityType"] = json!("RealUserMonitor");
    let mut container = metric(project, docker_host, "container.cpu.utilization", at);
    container["attributes"] = json!({
        "resource.host.name": "app-1",
        "resource.container.runtime": "docker",
        "resource.container.name": "api",
    });
    clickhouse
        .insert_json_each_row_bytes(
            "MetricItemV3",
            ndjson(&[
                metric(project, checkout, "http.server.duration", at),
                container,
                metric(project, checkout, "network.transceiver.rx_power", at),
                vital,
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

    let dev_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" (version, "projectId", name, slug, hostname, "transceiverSnapshot")
           VALUES (1, $1, 'Core Switch', $2, 'core-sw.local', $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("core-sw-{}", Uuid::new_v4().simple()))
    .bind(json!([
        {
            "interfaceIndex": 1,
            "interfaceName": "Eth1/1",
            "isPresent": true,
            "vendor": "FS",
            "partNumber": "SFP-10GLR",
            "health": "healthy",
            "measurements": {
                "rxPower": {
                    "readings": [{ "value": -4.2 }],
                    "thresholds": { "lowAlarm": -16.4, "highAlarm": 2.0 }
                }
            }
        }
    ]))
    .fetch_one(&pool)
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
    install();
    let checkout_id = checkout.to_string();
    for (tool, arguments, field, wanted) in [
        ("search_logs", json!({}), "body", "pool exhausted"),
        (
            "search_logs",
            json!({ "serviceId": checkout_id }),
            "body",
            "pool exhausted",
        ),
        (
            "log_histogram",
            json!({ "serviceId": checkout_id }),
            "Error",
            "1",
        ),
        (
            "query_metrics",
            json!({ "metricName": "http.server.duration", "entityId": checkout_id }),
            "value",
            "12.5",
        ),
        (
            "query_containers",
            json!({ "resourceType": "DockerHost", "resourceId": docker_host.to_string() }),
            "container",
            "api",
        ),
        (
            "query_rum_web_vitals",
            json!({ "rumApplicationId": shop.to_string() }),
            "vital",
            "LCP",
        ),
        (
            "search_security_events",
            json!({}),
            "message",
            "five failed sign-ins",
        ),
        ("security_event_summary", json!({}), "count", "1"),
        (
            "recent_changes",
            json!({}),
            "detail",
            "checkout: checkout 2.4.1",
        ),
        (
            "recent_changes",
            json!({}),
            "changeId",
            change.to_string().as_str(),
        ),
        (
            "get_change_details",
            json!({ "changeId": change.to_string() }),
            "type",
            "Deployment",
        ),
        (
            "baseline_anomaly",
            json!({ "metricName": "http.server.duration" }),
            "verdict",
            "insufficient baseline data",
        ),
    ] {
        let read = told(&tools, project, tool, arguments).await?;
        assert_eq!(fields(&read, field), [wanted], "{tool}: {read}");
    }
    for (tool, arguments, key) in [
        (
            "query_network_transceivers",
            json!({ "networkDeviceId": dev_id.to_string() }),
            "transceivers",
        ),
        ("get_profile_hotspots", json!({}), "profiles"),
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
    let indicators = answer(
        &tools,
        project,
        "lookup_threat_intel",
        json!({ "values": ["203.0.113.7"] }),
    )
    .await?;
    assert_eq!(indicators["indicators"][0]["source"], json!("Abuse feed"));

    // The spans: the company AI tool's chat is left out of every read of them...
    let no_chat = format!("Trace {CHAT_TRACE} (0 spans)\n(no data found)");
    assert_eq!(span_names(&tools, project).await?, ["GET /checkout"]);
    assert_eq!(
        trace_of(&tools, project, CHECKOUT_TRACE).await?,
        format!("Trace {CHECKOUT_TRACE} (1 spans)\n- GET /checkout (40ms) [ERROR]")
    );
    assert_eq!(trace_of(&tools, project, CHAT_TRACE).await?, no_chat);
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
    assert_eq!(span_names(&shared, project).await?, ["GET /checkout"]);
    assert_eq!(trace_of(&shared, project, CHAT_TRACE).await?, no_chat);

    // ... and is read for someone who may read it, a project's owners and admins.
    let readers = shared
        .for_company_ai_chat_readers()
        .ok_or("the project's tools read the chats for their readers")?;
    let the_chat =
        format!("Trace {CHAT_TRACE} (1 spans)\n- chat: what is the refund policy (40ms) [ERROR]");
    assert_eq!(
        span_names(readers.as_ref(), project).await?,
        ["GET /checkout", "chat: what is the refund policy"]
    );
    assert_eq!(
        trace_of(readers.as_ref(), project, CHAT_TRACE).await?,
        the_chat
    );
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
    assert_eq!(trace_of(&tools, project, CHAT_TRACE).await?, the_chat);
    Ok(())
}

fn label_scoped_viewer_props(
    project: Uuid,
    user: Uuid,
    label_id: Uuid,
    permissions: &[&str],
) -> InteractionProps {
    let mut perms_map = HashMap::new();
    perms_map.insert(
        project.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|p| UserPermission {
                    permission: (*p).to_string(),
                    label_ids: vec![label_id.to_string()],
                    is_block_permission: false,
                    scope: None,
                    team_id: None,
                    team_name: None,
                })
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    InteractionProps {
        tenant_id: Some(project.to_string()),
        user_id: Some(user.to_string()),
        user_tenant_access_permission: perms_map,
        ..InteractionProps::default()
    }
}

/// Regression for #16405: `lookup_threat_intel` deduplicates by `version` via `argMax`
/// and excludes revoked, expired (`validUntil`), not-yet-valid (`validFrom`), and
/// past-`retentionDate` rows while matching case-insensitively.
#[tokio::test]
async fn lookup_threat_intel_deduplicates_version_and_excludes_revoked_and_expired() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, clickhouse) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?
    );
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'TI', $1) RETURNING "_id""#,
    )
    .bind(format!("ti-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let now = Utc::now();
    let future = ch_time(now + Duration::hours(24));
    let past = ch_time(now - Duration::hours(24));
    let ret_future = (now + Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let ret_past = (now - Duration::days(2))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let created = now.format("%Y-%m-%d %H:%M:%S").to_string();

    let make_ti = |feed_id: &str,
                   stix_id: &str,
                   val: &str,
                   version: u64,
                   revoked: bool,
                   valid_from: &str,
                   valid_until: &str,
                   retention: &str,
                   confidence: i32| {
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project.to_string(),
            "feedId": feed_id,
            "feedName": "Threat Feed",
            "stixId": stix_id,
            "indicatorType": "domain-name",
            "indicatorValue": val,
            "indicatorName": "ioc",
            "confidence": confidence,
            "revoked": revoked,
            "version": version,
            "validFrom": valid_from,
            "validUntil": valid_until,
            "retentionDate": retention,
            "createdAt": created,
        })
    };

    let rows = vec![
        // Revoked in v2 after being active in v1 -> MUST be excluded!
        make_ti(
            "f1",
            "s-rev",
            "revoked.evil",
            1,
            false,
            &past,
            &future,
            &ret_future,
            90,
        ),
        make_ti(
            "f1",
            "s-rev",
            "revoked.evil",
            2,
            true,
            &past,
            &future,
            &ret_future,
            90,
        ),
        // Expired validUntil -> MUST be excluded!
        make_ti(
            "f1",
            "s-exp",
            "expired.evil",
            1,
            false,
            &past,
            &past,
            &ret_future,
            85,
        ),
        // Future validFrom -> MUST be excluded!
        make_ti(
            "f1",
            "s-fut",
            "future.evil",
            1,
            false,
            &future,
            &future,
            &ret_future,
            85,
        ),
        // Past retentionDate -> MUST be excluded!
        make_ti(
            "f1",
            "s-ret",
            "retained.evil",
            1,
            false,
            &past,
            &future,
            &ret_past,
            85,
        ),
        // Active, updated from confidence 50 (v1) to 95 (v2) -> MUST return single v2 row!
        make_ti(
            "f1",
            "s-act",
            "active.evil",
            1,
            false,
            &past,
            &future,
            &ret_future,
            50,
        ),
        make_ti(
            "f1",
            "s-act",
            "active.evil",
            2,
            false,
            &past,
            &future,
            &ret_future,
            95,
        ),
    ];
    clickhouse
        .insert_json_each_row_bytes("ThreatIntelIndicatorItemV1", ndjson(&rows).as_bytes())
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

    let res = answer(
        &tools,
        project,
        "lookup_threat_intel",
        json!({
            "values": [
                "revoked.evil",
                "expired.evil",
                "future.evil",
                "retained.evil",
                "ACTIVE.EVIL"
            ]
        }),
    )
    .await?;

    assert_eq!(
        res["count"],
        json!(1),
        "only active v2 row should match: {res}"
    );
    assert_eq!(res["indicators"][0]["indicatorValue"], json!("active.evil"));
    assert_eq!(res["indicators"][0]["confidence"], json!(95));
    Ok(())
}

/// Regression for #16406 & #16407: `query_rum_web_vitals`, `query_containers`, and
/// `query_network_transceivers` match canonical metrics, scope by resource ID, group
/// per container/interface, honor `sortBy`/`vital`/`interfaceName`, and enforce parent
/// resource visibility under `viewer_resource_access`.
#[tokio::test]
async fn rum_containers_and_transceivers_scope_group_and_enforce_viewer_rbac() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Scope', $1) RETURNING "_id""#,
    )
    .bind(format!("scope-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let user_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug, "isEmailVerified") VALUES (1, $1, $2, TRUE) RETURNING "_id""#,
    )
    .bind(format!("viewer-{}@example.com", Uuid::new_v4().simple()))
    .bind(format!("viewer-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let allowed_label: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color) VALUES (1, $1, 'Allowed', $2, '#00ff00') RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("allowed-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let hidden_label: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color) VALUES (1, $1, 'Hidden', $2, '#ff0000') RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("hidden-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    // Seed two RUM apps (one labeled Allowed, one Hidden)
    let app_a: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RumApplication" (version, "projectId", name, slug, "appIdentifier") VALUES (1, $1, 'App A', $2, $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("app-a-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let app_b: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "RumApplication" (version, "projectId", name, slug, "appIdentifier") VALUES (1, $1, 'App B', $2, $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("app-b-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "RumApplicationLabel" ("rumApplicationId", "labelId") VALUES ($1, $2), ($3, $4)"#)
        .bind(app_a)
        .bind(allowed_label)
        .bind(app_b)
        .bind(hidden_label)
        .execute(&pool)
        .await?;

    // Seed two DockerHosts (one Allowed, one Hidden)
    let host_a: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost" (version, "projectId", name, slug, "hostIdentifier") VALUES (1, $1, 'Host A', $2, $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("host-a-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let host_b: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost" (version, "projectId", name, slug, "hostIdentifier") VALUES (1, $1, 'Host B', $2, $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("host-b-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DockerHostLabel" ("dockerHostId", "labelId") VALUES ($1, $2), ($3, $4)"#,
    )
    .bind(host_a)
    .bind(allowed_label)
    .bind(host_b)
    .bind(hidden_label)
    .execute(&pool)
    .await?;

    // Seed two NetworkDevices (one Allowed, one Hidden) with PG transceiverSnapshot (#16582)
    let dev_a: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" (version, "projectId", name, slug, hostname, "transceiverSnapshot")
           VALUES (1, $1, 'Switch A', $2, 'sw-a.local', $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("dev-a-{}", Uuid::new_v4().simple()))
    .bind(json!([
        {
            "interfaceIndex": 1,
            "interfaceName": "eth0",
            "interfaceAlias": "Uplink-0",
            "isPresent": true,
            "vendor": "FS",
            "partNumber": "SFP-0",
            "health": "healthy",
            "measurements": {
                "rxPower": {
                    "readings": [{ "value": -4.5 }],
                    "thresholds": { "lowAlarm": -16.4, "highAlarm": 2.0 }
                }
            }
        },
        {
            "interfaceIndex": 2,
            "interfaceName": "eth1",
            "isPresent": true,
            "vendor": "FS",
            "partNumber": "SFP-1",
            "health": "alarm",
            "measurements": {
                "rxPower": {
                    "readings": [{ "value": -19.5 }],
                    "thresholds": { "lowAlarm": -16.4, "highAlarm": 2.0 }
                }
            }
        }
    ]))
    .fetch_one(&pool)
    .await?;
    let dev_b: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" (version, "projectId", name, slug, hostname, "transceiverSnapshot")
           VALUES (1, $1, 'Switch B', $2, 'sw-b.local', $3) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("dev-b-{}", Uuid::new_v4().simple()))
    .bind(json!([
        {
            "interfaceIndex": 9,
            "interfaceName": "eth9",
            "isPresent": true,
            "health": "alarm"
        }
    ]))
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId") VALUES ($1, $2), ($3, $4)"#)
        .bind(dev_a)
        .bind(allowed_label)
        .bind(dev_b)
        .bind(hidden_label)
        .execute(&pool)
        .await?;

    let at = Utc::now() - Duration::minutes(5);
    let m_with_attrs = |entity: Uuid, name: &str, value: f64, attrs: Value| {
        let kind = match name.split_once('.') {
            Some(("web_vital", _)) => "RealUserMonitor",
            Some(("container", _)) => "DockerHost",
            _ => "NetworkDevice",
        };
        row(
            project,
            entity,
            json!({
                "name": name,
                "primaryEntityType": kind,
                "time": ch_time(at),
                "timeUnixNano": nanos(at),
                "value": value,
                "attributes": attrs,
                "entityKeys": [],
            }),
        )
    };

    let metrics = vec![
        // RUM Web Vitals (canonical underscore names!)
        m_with_attrs(app_a, "web_vital.lcp", 1200.0, json!({})),
        m_with_attrs(app_a, "web_vital.inp", 80.0, json!({})),
        m_with_attrs(app_b, "web_vital.lcp", 9900.0, json!({})),
        // Containers on Host A (api has higher CPU; worker has higher memory) and Host B (secret)
        m_with_attrs(
            host_a,
            "container.cpu.utilization",
            0.85,
            json!({ "resource.container.runtime": "docker", "resource.container.name": "api", "resource.container.image.name": "api:1" }),
        ),
        m_with_attrs(
            host_a,
            "container.memory.percent",
            30.0,
            json!({ "resource.container.runtime": "docker", "resource.container.name": "api" }),
        ),
        m_with_attrs(
            host_a,
            "container.cpu.utilization",
            0.20,
            json!({ "resource.container.runtime": "docker", "resource.container.name": "worker", "resource.container.image.name": "worker:1" }),
        ),
        m_with_attrs(
            host_a,
            "container.memory.percent",
            92.0,
            json!({ "resource.container.runtime": "docker", "resource.container.name": "worker" }),
        ),
        m_with_attrs(
            host_b,
            "container.cpu.utilization",
            0.99,
            json!({ "resource.container.runtime": "docker", "resource.container.name": "secret-db" }),
        ),
        // Transceivers on Switch A (eth0, eth1) and Switch B (eth9)
        m_with_attrs(
            dev_a,
            "network.transceiver.rx_power",
            -4.5,
            json!({ "interface.name": "eth0", "transceiver.name": "SFP-0" }),
        ),
        m_with_attrs(
            dev_a,
            "network.transceiver.rx_power",
            -8.2,
            json!({ "interface.name": "eth1", "transceiver.name": "SFP-1" }),
        ),
        m_with_attrs(
            dev_b,
            "network.transceiver.rx_power",
            -22.0,
            json!({ "interface.name": "eth9", "transceiver.name": "SFP-9" }),
        ),
    ];
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&metrics).as_bytes())
        .await?;

    let server = ch_db.server();
    let reads: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_tools =
        PgClickHouseToolExecutor::new(pool.clone(), Some(Arc::clone(&reads)), caller(project));
    let viewer_tools =
        PgClickHouseToolExecutor::new(pool.clone(), Some(Arc::clone(&reads)), caller(project))
            .with_viewer_resource_access(
                Arc::clone(&pg_service),
                label_scoped_viewer_props(
                    project,
                    user_id,
                    allowed_label,
                    &[
                        "ReadRumApplication",
                        "ReadDockerHost",
                        "ReadNetworkDevice",
                        "ReadTelemetryServiceMetrics",
                    ],
                ),
            );

    // 1. RUM Web Vitals (#16406): canonical web_vital.*, app scoping, vital filter, viewer RBAC.
    install();
    for (tools, vital, metric, average) in [
        (&project_tools, "lcp", "web_vital.lcp", "1200"),
        (&viewer_tools, "lcp", "web_vital.lcp", "1200"),
        (&viewer_tools, "inp", "web_vital.inp", "80"),
    ] {
        let rum_a = told(
            tools,
            project,
            "query_rum_web_vitals",
            json!({ "rumApplicationId": app_a.to_string(), "vital": vital }),
        )
        .await?;
        assert_eq!(fields(&rum_a, "metricName"), [metric], "{rum_a}");
        assert_eq!(fields(&rum_a, "average"), [average], "{rum_a}");
    }

    // Hidden RUM app denied for label-scoped viewer, and nothing is read without an application.
    let rum_denied = viewer_tools
        .execute_observability_tool(
            &project.to_string(),
            "query_rum_web_vitals",
            &json!({ "rumApplicationId": app_b.to_string() })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        )
        .await;
    assert!(
        rum_denied.is_err(),
        "hidden RumApplication must be denied: {rum_denied:?}"
    );
    let rum_omitted = told(
        &viewer_tools,
        project,
        "query_rum_web_vitals",
        json!({ "vital": "lcp" }),
    )
    .await;
    assert_eq!(
        rum_omitted.err().as_deref(),
        Some("rumApplicationId is required. Use query_rum_applications to find it.")
    );

    // 2. Containers (#16407): resourceId scoping, per-container grouping, sortBy=memory, viewer RBAC.
    for tools in [&project_tools, &viewer_tools] {
        let containers = told(
            tools,
            project,
            "query_containers",
            json!({
                "resourceType": "DockerHost",
                "resourceId": host_a.to_string(),
                "sortBy": "memory"
            }),
        )
        .await?;
        assert_eq!(
            fields(&containers, "container"),
            ["worker", "api"],
            "{containers}"
        );
    }

    let host_denied = viewer_tools
        .execute_observability_tool(
            &project.to_string(),
            "query_containers",
            &json!({ "resourceType": "DockerHost", "resourceId": host_b.to_string() })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        )
        .await;
    assert!(
        host_denied.is_err(),
        "hidden DockerHost must be denied: {host_denied:?}"
    );
    let containers_omitted = told(&viewer_tools, project, "query_containers", json!({})).await;
    assert_eq!(
        containers_omitted.err().as_deref(),
        Some("resourceType must be DockerHost or PodmanHost: only a Docker or Podman host reports its containers.")
    );

    // 3. Transceivers (#16582): PG NetworkDevice.transceiverSnapshot, interfaceName/problemsOnly, viewer RBAC.
    let transceivers = answer(
        &project_tools,
        project,
        "query_network_transceivers",
        json!({ "networkDeviceId": dev_a.to_string(), "interfaceName": "ETH0" }),
    )
    .await?;
    assert_eq!(transceivers["count"], json!(1), "{transceivers}");
    assert_eq!(transceivers["transceivers"][0]["port"], json!("eth0"));
    assert_eq!(transceivers["transceivers"][0]["optic"], json!("FS SFP-0"));
    assert_eq!(transceivers["networkDeviceId"], json!(dev_a.to_string()));

    let problems_only = answer(
        &project_tools,
        project,
        "query_network_transceivers",
        json!({ "networkDeviceId": dev_a.to_string(), "problemsOnly": true }),
    )
    .await?;
    assert_eq!(problems_only["count"], json!(1), "{problems_only}");
    assert_eq!(problems_only["transceivers"][0]["port"], json!("eth1"));

    let dev_denied = viewer_tools
        .execute_observability_tool(
            &project.to_string(),
            "query_network_transceivers",
            &json!({ "networkDeviceId": dev_b.to_string() })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        )
        .await;
    assert!(
        dev_denied.is_err(),
        "hidden NetworkDevice must be denied: {dev_denied:?}"
    );
    let missing_id = viewer_tools
        .execute_observability_tool(
            &project.to_string(),
            "query_network_transceivers",
            &json!({}).as_object().cloned().unwrap_or_default(),
        )
        .await;
    assert!(
        missing_id.is_err(),
        "missing networkDeviceId must fail cleanly: {missing_id:?}"
    );

    Ok(())
}
