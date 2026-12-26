//! What a drop or sample filter being written would take (`POST /api/telemetry/logs/drop-filter-impact`
//! and `/api/telemetry/traces/drop-filter-impact`), through the router over a PostgreSQL and a
//! ClickHouse database of the test's own: the last day's records the query matches, read as
//! ingest reads it, what Security Events reads of them, its rules that fire at a count, and who
//! may ask. What an API client is told beforehand (`POST /telemetry/logs/drop-filter-estimate`)
//! counts the same logs. A program that writes a filter is told in short by the answer
//! (`X-OneUptime-Write-Warning`, #18680).
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, send_json, user_headers, HttpResponse,
    TestResult,
};
use crate::public_metrics_are_the_teams_pg_ch::AnOwnerOf;
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{BaseApiRouter, BaseApiState, InMemoryAuthResolver};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseConfig;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::drop_filter_impact::DropFilterWarnings;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const LOGS: &str = "/api/telemetry/logs/drop-filter-impact";
const TRACES: &str = "/api/telemetry/traces/drop-filter-impact";
const LOGS_ESTIMATE: &str = "/telemetry/logs/drop-filter-estimate";

/// The platform's router over `pool`, counting in `clickhouse`.
fn platform_over(pool: &PgPool, clickhouse: &TestClickHouseDatabase) -> (Router, Arc<TwinStore>) {
    let (state, store) = state_over(pool, clickhouse_of(clickhouse));
    (common::router(state), store)
}

/// How a server reaches `clickhouse`.
fn clickhouse_of(clickhouse: &TestClickHouseDatabase) -> ClickHouseConfig {
    let mut ch = ClickHouseConfig::new(clickhouse.server().base_url.clone());
    ch.database = clickhouse.database().to_string();
    ch.username = clickhouse.server().username.clone();
    ch.password = clickhouse.server().password.clone();
    ch
}

/// The platform's state over `pool`, counting in `ch`, and the store that seeds it.
fn state_over(pool: &PgPool, ch: ClickHouseConfig) -> (Arc<PlatformDomainState>, Arc<TwinStore>) {
    let config = PlatformConfig::default().with_clickhouse(ch);
    let store = TwinStore::over(pool.clone(), &config);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_hooked_service(Arc::new(service));
    (Arc::new(state), store)
}

async fn post(
    router: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let response: HttpResponse = send_json(router, Method::POST, uri, headers, &body).await?;
    Ok((response.status, response.json()?))
}

/// A log line of `project`, written at `time` by `service`, stored as ingest stores it.
fn log_row(
    project: &str,
    service: &str,
    severity: &str,
    body: &str,
    attributes: Value,
    time: DateTime<Utc>,
) -> Value {
    json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(time),
        "timeUnixNano": 0,
        "severityText": severity,
        "severityNumber": 9,
        "attributes": attributes,
        "body": body,
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

/// A span of `project`, started at `time` by `service`.
fn span_row(project: &str, service: &str, name: &str, time: DateTime<Utc>) -> Value {
    json!({
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "startTime": format_clickhouse_datetime64(time),
        "endTime": format_clickhouse_datetime64(time),
        "traceId": Uuid::new_v4().simple().to_string(),
        "spanId": Uuid::new_v4().simple().to_string()[..16].to_string(),
        "name": name,
        "kind": "SpanKindServer",
        "attributes": {},
        "retentionDate": format_clickhouse_datetime(time + Duration::days(15)),
        "_id": Uuid::now_v7().to_string(),
        "createdAt": format_clickhouse_datetime(time),
    })
}

/// A search for `searched` in the shop of `project`: a request its server answered.
fn search_row(project: &str, service: &str, searched: &str, time: DateTime<Utc>) -> Value {
    let mut row = span_row(project, service, "GET /search", time);
    row["kind"] = json!("SPAN_KIND_SERVER");
    row["attributes"] = json!({ "url.path": "/search", "url.query": format!("q={searched}") });
    row
}

/// A detection rule of `project` that fires at `threshold` events of one address.
fn detection_rule(
    project: &str,
    id: &str,
    name: &str,
    threshold: i64,
    enabled: bool,
    distinct: Option<&str>,
) -> Value {
    json!({
        "_id": id, "projectId": project, "name": name, "sigmaRuleYaml": "title: t", "isEnabled": enabled,
        "isRealTime": false, "evaluationIntervalInMinutes": 5, "groupByField": "principalIp",
        "matchCountThreshold": threshold, "distinctCountField": distinct,
        "shouldCreateAlert": true, "shouldCreateIncident": false,
        "shouldWriteDetectionFinding": true, "shouldCreateCase": true,
    })
}

async fn store_rows(ch: &ou_db_ch::ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let written: Vec<String> = rows.iter().map(Value::to_string).collect();
    ch.insert_json_each_row_bytes(table, written.join("\n").as_bytes())
        .await?;
    Ok(())
}

/// The answer's count, as `(state, total, matched, securityEventsRead, isScoped)`.
fn count_of(answer: &Value) -> (Value, Value, Value, Value, Value) {
    let count = &answer["count"];
    (
        count["state"].clone(),
        count["total"].clone(),
        count["matched"].clone(),
        count["securityEventsRead"].clone(),
        count["isScoped"].clone(),
    )
}

/// The readers of a project with none: every kind checked, none read.
fn readers_without_monitors() -> Value {
    let none = json!({ "readers": [], "hiddenCount": 0, "isChecked": true });
    json!({
        "Monitor": none, "Dashboard": none, "SavedView": none,
        "RecordingRule": none, "ServiceLevelObjective": none,
    })
}

/// A Logs monitor of `project` named `name`, with `step` as its Logs step.
async fn seed_log_monitor(
    store: &TwinStore,
    project: &str,
    status: &str,
    name: &str,
    step: Value,
) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [
            { "_type": "MonitorStep", "value": { "id": Uuid::new_v4().to_string(), "logMonitor": step } }
        ] }
    });
    store
        .seed_row(
            "Monitor",
            json!({
                "_id": id, "projectId": project, "name": name, "monitorType": "Logs",
                "currentMonitorStatusId": status, "monitorSteps": steps,
            }),
        )
        .await?;
    Ok(id)
}

#[tokio::test]
async fn a_filter_counts_the_last_days_logs_it_matches_as_ingest_reads_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, &ch_db);
    let project_id = Uuid::new_v4();
    let project = project_id.to_string();
    let analytics = analytics_router(Arc::new(AnalyticsApiState::new(
        ch.clone(),
        Arc::new(AnOwnerOf(project_id)),
    )));
    let other_project = Uuid::new_v4().to_string();
    let service = Uuid::new_v4().to_string();
    let now = Utc::now();
    let hour = Duration::hours(1);
    store_rows(
        &ch,
        "LogItemV3Local",
        &[
            log_row(
                &project,
                &service,
                "DEBUG",
                "cache miss",
                json!({ "env": "prod" }),
                now - hour,
            ),
            log_row(
                &project,
                &service,
                "DEBUG",
                "Failed password for root from 203.0.113.9 port 22 ssh2",
                json!({}),
                now - hour * 2,
            ),
            log_row(
                &project,
                &service,
                "INFO",
                "GET /health 200",
                json!({ "resource.env": "prod" }),
                now - hour * 3,
            ),
            // Before the day, and another project's.
            log_row(
                &project,
                &service,
                "DEBUG",
                "old",
                json!({}),
                now - hour * 30,
            ),
            log_row(
                &other_project,
                &service,
                "DEBUG",
                "theirs",
                json!({}),
                now - hour,
            ),
        ],
    )
    .await?;
    let owner = user_headers("drop-filter-owner", &project);
    let ask = |query: &str| json!({ "filterQuery": query, "action": "drop" });

    // No Security Events here: the count of what it reads is none of the answer.
    let (status, answer) = post(&router, LOGS, &owner, ask("severityText = 'DEBUG'")).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        count_of(&answer),
        (
            json!("counted"),
            json!(3),
            json!(2),
            Value::Null,
            json!(false)
        )
    );
    assert_eq!(answer["signal"], "log");
    assert_eq!(answer["action"], "drop");
    assert_eq!(answer["keepPercentage"], 0);
    assert_eq!(answer["isQueryReadable"], true);
    assert_eq!(answer["count"]["lookbackInHours"], 24);
    assert_eq!(answer["count"]["timeLimitInSeconds"], 10);
    assert_eq!(answer["readers"], readers_without_monitors());
    assert_eq!(
        answer["securityEvents"],
        json!({
            "isChecked": true, "sources": [],
            "thresholdRules": { "rules": [], "hiddenCount": 0, "isChecked": true },
            "keepsWhatSecurityEventsReads": false,
        })
    );

    // Fields as ingest reads them: an attribute by its key or as resource.<key>, a field the row
    // lacks as the attribute, LIKE without % anywhere whatever the case, with % the whole value.
    for (query, matched) in [
        ("attributes.env = 'prod'", 2),
        ("env = 'prod'", 2),
        ("body LIKE 'CACHE'", 1),
        ("body LIKE 'failed%root%'", 1),
        ("body LIKE 'failed%'", 1),
        ("body LIKE 'root%'", 0),
        ("severityText IN ('INFO', 'WARN') OR body = 'cache miss'", 2),
        ("NOT severityText = 'DEBUG'", 1),
        ("severityText != 'DEBUG' AND env = 'prod'", 1),
    ] {
        let (_, answer) = post(&router, LOGS, &owner, ask(query)).await?;
        assert_eq!(answer["count"]["matched"], matched, "{query}: {answer}");
        assert_eq!(answer["count"]["total"], 3, "{query}");
        let (_, estimate) = post(&analytics, LOGS_ESTIMATE, &[], ask(query)).await?;
        assert_eq!(estimate["matchingLogs"], matched, "{query}: {estimate}");
        assert_eq!(estimate["totalLogs"], 3, "{query}");
    }

    // A query ingest cannot read takes nothing, and nothing reads what it takes.
    let (status, answer) = post(&router, LOGS, &owner, ask("severityText ! 'DEBUG'")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["isQueryReadable"], false);
    assert_eq!(
        count_of(&answer),
        (
            json!("counted"),
            json!(0),
            json!(0),
            Value::Null,
            json!(false)
        )
    );
    assert_eq!(answer["readers"]["Monitor"]["isChecked"], true);
    assert_eq!(answer["securityEvents"]["isChecked"], true);

    // With "Your logs" on, the lines its scan reads are counted.
    store
        .seed_row(
            "SecurityLogSource",
            json!({ "projectId": project, "isEnabled": true }),
        )
        .await?;
    let (_, answer) = post(&router, LOGS, &owner, ask("severityText = 'DEBUG'")).await?;
    assert_eq!(
        count_of(&answer),
        (json!("counted"), json!(3), json!(2), json!(1), json!(false))
    );
    assert_eq!(answer["securityEvents"]["sources"], json!(["logs"]));

    // One of OneUptime's own OpenStack filters keeps what Security Events reads.
    let (_, answer) = post(
        &router,
        LOGS,
        &owner,
        json!({ "filterQuery": "openstack.log.level = 'DEBUG'", "name": "OpenStack: DEBUG lines" }),
    )
    .await?;
    assert_eq!(
        answer["securityEvents"]["keepsWhatSecurityEventsReads"],
        true
    );
    Ok(())
}

#[tokio::test]
async fn a_sample_names_the_rules_that_fire_at_a_count() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, &ch_db);
    let project = Uuid::new_v4().to_string();
    let service = Uuid::new_v4().to_string();
    let now = Utc::now();
    store_rows(
        &ch,
        "LogItemV3Local",
        &[log_row(
            &project,
            &service,
            "INFO",
            "Failed password for invalid user admin from 203.0.113.9 port 22 ssh2",
            json!({}),
            now - Duration::minutes(5),
        )],
    )
    .await?;
    store
        .seed_row(
            "SecurityLogSource",
            json!({ "projectId": project, "isEnabled": true }),
        )
        .await?;
    let rule = |id: &str, name: &str, threshold: i64, enabled: bool, distinct: Option<&str>| {
        detection_rule(&project, id, name, threshold, enabled, distinct)
    };
    let brute_force = Uuid::new_v4().to_string();
    let spraying = Uuid::new_v4().to_string();
    store
        .seed_row(
            "DetectionRule",
            rule(&brute_force, "Brute force", 10, true, None),
        )
        .await?;
    store
        .seed_row(
            "DetectionRule",
            rule(&spraying, "Spraying", 5, true, Some("principalUser")),
        )
        .await?;
    // Turned off, or firing at the first event: none of the answer.
    let off = Uuid::new_v4().to_string();
    let every_one = Uuid::new_v4().to_string();
    store
        .seed_row("DetectionRule", rule(&off, "Off", 3, false, None))
        .await?;
    store
        .seed_row(
            "DetectionRule",
            rule(&every_one, "Every one", 1, true, None),
        )
        .await?;
    let owner = user_headers("drop-filter-sampler", &project);
    let sample = json!({ "filterQuery": "body LIKE 'password'", "action": "sample", "samplePercentage": 10 });
    let (status, answer) = post(&router, LOGS, &owner, sample.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["action"], "sample");
    assert_eq!(answer["keepPercentage"], 10);
    assert_eq!(answer["count"]["securityEventsRead"], 1);
    assert_eq!(
        answer["securityEvents"]["thresholdRules"],
        json!({
            "rules": [
                { "id": spraying, "name": "Spraying", "threshold": 5, "windowInMinutes": 5, "neededWhenSampled": 50, "countsDistinct": true },
                { "id": brute_force, "name": "Brute force", "threshold": 10, "windowInMinutes": 5, "neededWhenSampled": 100, "countsDistinct": false },
            ],
            "hiddenCount": 0,
            "isChecked": true,
        })
    );
    // Someone who may write filters but not read detection rules sees how many, not which.
    let writer = member_headers("drop-filter-writer", &project, "CreateProjectLogDropFilter");
    let (status, answer) = post(&router, LOGS, &writer, sample).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["securityEvents"]["thresholdRules"],
        json!({ "rules": [], "hiddenCount": 2, "isChecked": true })
    );
    // A drop takes everything it matches: no rule is asked about.
    let (_, answer) = post(
        &router,
        LOGS,
        &owner,
        json!({ "filterQuery": "body LIKE 'password'", "action": "drop" }),
    )
    .await?;
    assert_eq!(
        answer["securityEvents"]["thresholdRules"]["rules"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn a_trace_filter_counts_the_spans_security_events_reads() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, &ch_db);
    let project = Uuid::new_v4().to_string();
    let service = Uuid::new_v4().to_string();
    let now = Utc::now();
    // Thirty searches of the last half an hour, eighteen of them an attack.
    let mut rows = vec![span_row(
        &project,
        &service,
        "POST /checkout",
        now - Duration::hours(2),
    )];
    for n in 0..30 {
        let searched = if n < 18 {
            "shoes' union select email from customers"
        } else {
            "shoes"
        };
        let time = now - Duration::minutes(n + 1);
        rows.push(search_row(&project, &service, searched, time));
    }
    store_rows(&ch, "SpanItemV3Local", &rows).await?;
    let owner = user_headers("trace-filter-owner", &project);
    let ask = json!({ "filterQuery": "name = 'GET /search'" });

    // Security Events reads nothing of this project.
    let (status, answer) = post(&router, TRACES, &owner, ask.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["signal"], "trace");
    let counted = |read: Value| (json!("counted"), json!(31), json!(30), read, json!(false));
    assert_eq!(count_of(&answer), counted(Value::Null));
    assert_eq!(answer["securityEvents"]["isChecked"], true);
    assert_eq!(answer["securityEvents"]["sources"], json!([]));

    // "Your logs" follows a log line into its request's span, and scans no span itself.
    store
        .seed_row(
            "SecurityLogSource",
            json!({ "projectId": project, "isEnabled": true }),
        )
        .await?;
    let (_, answer) = post(&router, TRACES, &owner, ask.clone()).await?;
    assert_eq!(count_of(&answer), counted(Value::Null));
    assert_eq!(answer["securityEvents"]["sources"], json!(["logs"]));

    // The Traces source does: the attacks among the searches are what the filter takes from it.
    store
        .seed_row(
            "SecurityTelemetrySource",
            json!({ "projectId": project, "kind": "traces", "isEnabled": true }),
        )
        .await?;
    let (_, answer) = post(&router, TRACES, &owner, ask).await?;
    assert_eq!(count_of(&answer), counted(json!(18)));
    assert_eq!(
        answer["securityEvents"],
        json!({
            "isChecked": true,
            "sources": ["logs", "traces"],
            "thresholdRules": { "rules": [], "hiddenCount": 0, "isChecked": true },
            "keepsWhatSecurityEventsReads": false,
        })
    );

    // A quarter of them kept: the rule that fires at twelve needs about 48.
    let wave = Uuid::new_v4().to_string();
    store
        .seed_row(
            "DetectionRule",
            detection_rule(&project, &wave, "A wave of attacks", 12, true, None),
        )
        .await?;
    let sample =
        |query: &str| json!({ "filterQuery": query, "action": "sample", "samplePercentage": 25 });
    let (_, answer) = post(&router, TRACES, &owner, sample("name = 'GET /search'")).await?;
    assert_eq!(answer["count"]["securityEventsRead"], 18);
    assert_eq!(
        answer["securityEvents"]["thresholdRules"],
        json!({
            "rules": [
                { "id": wave, "name": "A wave of attacks", "threshold": 12, "windowInMinutes": 5, "neededWhenSampled": 48, "countsDistinct": false },
            ],
            "hiddenCount": 0,
            "isChecked": true,
        })
    );
    // A sample of spans it does not read leaves its rules as they are.
    let (_, answer) = post(&router, TRACES, &owner, sample("name = 'POST /checkout'")).await?;
    assert_eq!(answer["count"]["matched"], 1);
    assert_eq!(answer["count"]["securityEventsRead"], 0);
    assert_eq!(
        answer["securityEvents"]["thresholdRules"]["rules"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn only_whoever_may_write_filters_asks_and_a_request_is_held_to_a_saved_filters_words(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, _ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, _store) = platform_over(&pool, &ch_db);
    let project = Uuid::new_v4().to_string();
    let ask = json!({ "filterQuery": "severityText = 'DEBUG'" });

    let (status, answer) = post(&router, LOGS, &[], ask.clone()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{answer}");
    let reader = member_headers("drop-filter-reader", &project, "ReadProjectLogDropFilter");
    assert_eq!(
        post(&router, LOGS, &reader, ask.clone()).await?,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "message": "You do not have the required permission to perform this action." })
        )
    );
    // A trace filter's writer may not ask of logs.
    let trace_writer = member_headers(
        "drop-filter-trace-writer",
        &project,
        "EditProjectTraceDropFilter",
    );
    assert_eq!(
        post(&router, LOGS, &trace_writer, ask.clone()).await?.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post(
            &router,
            TRACES,
            &trace_writer,
            json!({ "filterQuery": "name = 'x'" })
        )
        .await?
        .0,
        StatusCode::OK
    );
    let outsider = outsider_headers("drop-filter-outsider", &project);
    assert_eq!(
        post(&router, LOGS, &outsider, ask.clone()).await?,
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "message": "You do not have permission to access this project." })
        )
    );
    // A key of the project asks too.
    assert_eq!(
        post(&router, LOGS, &api_key_headers(&project), ask)
            .await?
            .0,
        StatusCode::OK
    );

    let owner = user_headers("drop-filter-asker", &project);
    for (body, refusal) in [
        (
            json!({ "filterQuery": "" }),
            "Filter query is required. A drop filter with an empty query matches every record, which would discard all of this project's logs. Add a condition, or delete the filter.",
        ),
        (
            json!({ "filterQuery": "a = 'b'", "action": "keep" }),
            "Choose the action: \"drop\" or \"sample\".",
        ),
        (
            json!({ "filterQuery": "a = 'b'", "action": "sample", "samplePercentage": 0 }),
            "Sample percentage is required when the action is \"Sample\". Enter the percentage of matching logs to keep, between 1 and 99.",
        ),
    ] {
        assert_eq!(
            post(&router, LOGS, &owner, body).await?,
            (StatusCode::BAD_REQUEST, json!({ "error": refusal }))
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_monitors_whose_queries_a_filter_reaches_are_named_or_counted() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, _ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, &ch_db);
    let project = Uuid::new_v4().to_string();
    let status = Uuid::new_v4().to_string();
    store
        .seed_row(
            "MonitorStatus",
            json!({
                "_id": status, "projectId": project, "name": "Operational", "color": "#2ecc71",
                "priority": 1, "isOperationalState": true, "isOfflineState": false,
            }),
        )
        .await?;
    let checkout = Uuid::new_v4().to_string();
    let errors = seed_log_monitor(
        &store,
        &project,
        &status,
        "Checkout errors",
        json!({
            "severityTexts": ["Error"],
            "attributes": { "env": "prod" },
            "body": "payment failed",
            "telemetryServiceIds": [{ "_type": "ObjectID", "value": checkout }],
            "groupByAttributes": ["region"],
        }),
    )
    .await?;
    let debug = seed_log_monitor(
        &store,
        &project,
        &status,
        "all debug",
        json!({ "severityTexts": ["Debug"] }),
    )
    .await?;
    let owner = user_headers("monitor-readers-owner", &project);
    let ask = |query: &str| json!({ "filterQuery": query });

    // A filter of debug lines reaches the debug monitor only.
    let (status_code, answer) = post(&router, LOGS, &owner, ask("severityText = 'Debug'")).await?;
    assert_eq!(status_code, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["readers"]["Monitor"],
        json!({
            "readers": [{ "id": debug, "name": "all debug", "reads": [] }],
            "hiddenCount": 0,
            "isChecked": true,
        })
    );
    assert_eq!(answer["readers"]["Dashboard"]["readers"], json!([]));

    // One on the body is not known to miss either: both are named, by name, with what they read.
    let (_, answer) = post(&router, LOGS, &owner, ask("body LIKE 'payment'")).await?;
    assert_eq!(
        answer["readers"]["Monitor"]["readers"],
        json!([
            { "id": debug, "name": "all debug", "reads": [] },
            {
                "id": errors, "name": "Checkout errors",
                "reads": [
                    { "part": "attributes", "key": "env", "use": "filter" },
                    { "part": "body", "use": "search" },
                    { "part": "attributes", "key": "region", "use": "groupBy" },
                ],
            },
        ])
    );

    // Another service's records: not the checkout monitor's, but the one of every service's.
    let (_, answer) = post(
        &router,
        LOGS,
        &owner,
        ask(&format!("primaryEntityId = '{}'", Uuid::new_v4())),
    )
    .await?;
    assert_eq!(
        answer["readers"]["Monitor"]["readers"],
        json!([{ "id": debug, "name": "all debug", "reads": [] }])
    );
    // Another environment's lines that are no debug lines, or spans: no monitor.
    let (_, answer) = post(
        &router,
        LOGS,
        &owner,
        ask("env = 'staging' AND severityText != 'Debug'"),
    )
    .await?;
    assert_eq!(answer["readers"]["Monitor"]["readers"], json!([]));
    let (_, answer) = post(&router, TRACES, &owner, ask("name = 'x'")).await?;
    assert_eq!(answer["readers"]["Monitor"]["readers"], json!([]));

    // Someone who may write filters but not read monitors sees how many, not which.
    let writer = member_headers(
        "monitor-readers-writer",
        &project,
        "CreateProjectLogDropFilter",
    );
    let (_, answer) = post(&router, LOGS, &writer, ask("body LIKE 'payment'")).await?;
    assert_eq!(
        answer["readers"]["Monitor"],
        json!({ "readers": [], "hiddenCount": 2, "isChecked": true })
    );
    Ok(())
}

#[tokio::test]
async fn the_request_slos_whose_entry_spans_a_trace_filter_takes_are_named() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, _ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, &ch_db);
    let project = Uuid::new_v4().to_string();
    let checkout = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Service",
            json!({ "_id": checkout, "projectId": project, "name": "checkout" }),
        )
        .await?;
    let slo = |id: &str, name: &str, sli_type: &str, archived: bool| {
        json!({
            "_id": id, "projectId": project, "name": name, "sliType": sli_type,
            "targetPercentage": 99.9, "isArchived": archived,
            "requestFilter": "name:\"POST /checkout\"",
        })
    };
    let (checkout_slo, archived, metric) = (
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
    );
    for (id, name, sli_type, is_archived) in [
        (&checkout_slo, "Checkout succeeds", "Request Success", false),
        (&archived, "Old checkout", "Request Success", true),
        (&metric, "Queue depth", "Metric", false),
    ] {
        store
            .seed_row(
                "ServiceLevelObjective",
                slo(id, name, sli_type, is_archived),
            )
            .await?;
        store
            .seed_row(
                "ServiceLevelObjectiveService",
                json!({ "serviceLevelObjectiveId": id, "serviceId": checkout }),
            )
            .await?;
    }
    let owner = user_headers("slo-readers-owner", &project);
    let ask = |query: &str| json!({ "filterQuery": query });

    let (status, answer) = post(&router, TRACES, &owner, ask("name = 'POST /checkout'")).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["readers"]["ServiceLevelObjective"],
        json!({
            "readers": [{
                "id": checkout_slo, "name": "Checkout succeeds",
                "reads": [{ "part": "spanName", "use": "filter" }],
            }],
            "hiddenCount": 0,
            "isChecked": true,
        })
    );
    // Other spans, spans that are no request's entry, or logs: no SLO.
    for (uri, query) in [
        (TRACES, "name = 'GET /health'"),
        (TRACES, "isEntrySpan = 'false'"),
        (LOGS, "severityText = 'Debug'"),
    ] {
        let (_, answer) = post(&router, uri, &owner, ask(query)).await?;
        assert_eq!(
            answer["readers"]["ServiceLevelObjective"]["readers"],
            json!([]),
            "{query}"
        );
    }
    // Someone who may write trace filters but not read SLOs sees how many, not which.
    let writer = member_headers(
        "slo-readers-writer",
        &project,
        "CreateProjectTraceDropFilter",
    );
    let (_, answer) = post(&router, TRACES, &writer, ask("name = 'POST /checkout'")).await?;
    assert_eq!(
        answer["readers"]["ServiceLevelObjective"],
        json!({ "readers": [], "hiddenCount": 1, "isChecked": true })
    );
    Ok(())
}

#[tokio::test]
async fn the_saved_views_and_recording_rules_whose_queries_a_filter_reaches_are_named() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, _ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, &ch_db);
    let project = Uuid::new_v4().to_string();
    let (debug_view, error_rule, checkout_rule) = (
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
    );
    store
        .seed_row(
            "LogSavedView",
            json!({
                "_id": debug_view, "projectId": project, "name": "Debug lines",
                "query": { "severityText": ["Debug"] },
            }),
        )
        .await?;
    store
        .seed_row(
            "LogRecordingRule",
            json!({
                "_id": error_rule, "projectId": project, "name": "Errors per region",
                "outputMetricName": "errors_per_region",
                "definition": {
                    "filter": { "severityTexts": ["Error"] },
                    "aggregationType": "Count",
                    "groupByAttributes": ["region"],
                },
            }),
        )
        .await?;
    store
        .seed_row(
            "TraceRecordingRule",
            json!({
                "_id": checkout_rule, "projectId": project, "name": "Checkout errors",
                "outputMetricName": "checkout_errors",
                "definition": {
                    "sources": [{ "onlyErrors": true, "spanNameRegex": "checkout" }],
                    "groupByAttribute": "name",
                },
            }),
        )
        .await?;
    let owner = user_headers("view-readers-owner", &project);
    let ask = |query: &str| json!({ "filterQuery": query });

    // Debug lines: the view of them, not the rule of errors.
    let (status, answer) = post(&router, LOGS, &owner, ask("severityText = 'Debug'")).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["readers"]["SavedView"],
        json!({
            "readers": [{ "id": debug_view, "name": "Debug lines", "list": "logs", "reads": [] }],
            "hiddenCount": 0,
            "isChecked": true,
        })
    );
    assert_eq!(answer["readers"]["RecordingRule"]["readers"], json!([]));
    // Error lines: the rule of them, with what it groups by.
    let (_, answer) = post(&router, LOGS, &owner, ask("severityText = 'Error'")).await?;
    assert_eq!(answer["readers"]["SavedView"]["readers"], json!([]));
    assert_eq!(
        answer["readers"]["RecordingRule"]["readers"],
        json!([{
            "id": error_rule, "name": "Errors per region", "list": "logs",
            "reads": [{ "part": "attributes", "key": "region", "use": "groupBy" }],
        }])
    );
    // Spans in error: the trace rule; spans that are not: none.
    let (_, answer) = post(&router, TRACES, &owner, ask("statusCode = 2")).await?;
    assert_eq!(
        answer["readers"]["RecordingRule"]["readers"],
        json!([{
            "id": checkout_rule, "name": "Checkout errors", "list": "traces",
            "reads": [
                { "part": "spanName", "use": "search" },
                { "part": "spanName", "use": "groupBy" },
            ],
        }])
    );
    let (_, answer) = post(&router, TRACES, &owner, ask("statusCode = 1")).await?;
    assert_eq!(answer["readers"]["RecordingRule"]["readers"], json!([]));

    // Someone who may write log filters but read neither views nor rules sees how many.
    let writer = member_headers(
        "view-readers-writer",
        &project,
        "CreateProjectLogDropFilter",
    );
    let (_, answer) = post(&router, LOGS, &writer, ask("severityText = 'Debug'")).await?;
    assert_eq!(
        answer["readers"]["SavedView"],
        json!({ "readers": [], "hiddenCount": 1, "isChecked": true })
    );
    Ok(())
}

#[tokio::test]
async fn the_dashboards_whose_widgets_read_what_a_filter_takes_are_named_with_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, _ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, &ch_db);
    let project = Uuid::new_v4().to_string();
    let board = Uuid::new_v4().to_string();
    let (debug_widget, spans_widget) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    store
        .seed_row(
            "Dashboard",
            json!({
                "_id": board, "projectId": project, "name": "Operations", "slug": "operations",
                "dashboardViewConfig": {
                    "_type": "DashboardViewConfig",
                    "components": [
                        {
                            "componentType": "LogChart", "componentId": debug_widget,
                            "arguments": { "chartTitle": "Debug volume", "severityFilters": ["Debug"] },
                        },
                        {
                            "componentType": "TraceChart", "componentId": spans_widget,
                            "arguments": { "title": "Spans by name", "groupByAttribute": "name" },
                        },
                        { "componentType": "Text", "arguments": { "text": "Runbook" } },
                    ],
                },
            }),
        )
        .await?;
    let owner = user_headers("dashboard-readers-owner", &project);
    let ask = |query: &str| json!({ "filterQuery": query });

    // Debug lines: the log chart of them; error lines: none.
    let (status, answer) = post(&router, LOGS, &owner, ask("severityText = 'Debug'")).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["readers"]["Dashboard"],
        json!({
            "readers": [{
                "id": board, "name": "Operations",
                "widgets": [{ "id": debug_widget, "title": "Debug volume", "type": "LogChart" }],
                "reads": [],
            }],
            "hiddenCount": 0,
            "isChecked": true,
        })
    );
    let (_, answer) = post(&router, LOGS, &owner, ask("severityText = 'Error'")).await?;
    assert_eq!(answer["readers"]["Dashboard"]["readers"], json!([]));
    // Any spans: the trace chart, which reads every span, grouped by name.
    let (_, answer) = post(&router, TRACES, &owner, ask("name = 'x'")).await?;
    assert_eq!(
        answer["readers"]["Dashboard"]["readers"],
        json!([{
            "id": board, "name": "Operations",
            "widgets": [{ "id": spans_widget, "title": "Spans by name", "type": "TraceChart" }],
            "reads": [{ "part": "spanName", "use": "groupBy" }],
        }])
    );
    // Someone who may write filters but not read dashboards sees how many.
    let writer = member_headers(
        "dashboard-readers-writer",
        &project,
        "CreateProjectLogDropFilter",
    );
    let (_, answer) = post(&router, LOGS, &writer, ask("severityText = 'Debug'")).await?;
    assert_eq!(
        answer["readers"]["Dashboard"],
        json!({ "readers": [], "hiddenCount": 1, "isChecked": true })
    );
    Ok(())
}

/// The routes a filter is written with by `callers`, telling a program what `platform` knows it
/// takes.
fn write_routes(
    pool: &PgPool,
    platform: Arc<PlatformDomainState>,
    callers: Arc<InMemoryAuthResolver>,
) -> Router {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let state = BaseApiState::new(Arc::new(service), callers)
        .with_write_warnings(Arc::new(DropFilterWarnings::new(platform)));
    BaseApiRouter::build_on(state, "/api")
}

/// Writes `data`, which is saved: the record's ID, when it is a new one, and what the answer warns
/// of.
async fn write(
    routes: &Router,
    method: Method,
    path: &str,
    caller: &[(&str, &str)],
    data: Value,
) -> TestResult<(String, Option<String>)> {
    let body = json!({ "data": data });
    let answer = send_json(routes, method, path, caller, &body).await?;
    assert_eq!(answer.status, StatusCode::OK, "{data}: {}", answer.text()?);
    let id = answer.json()?["_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let warning = answer.header("x-oneuptime-write-warning");
    Ok((id, warning.map(str::to_owned)))
}

#[tokio::test]
async fn a_program_that_writes_a_drop_filter_is_told_what_it_takes() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (platform, store) = state_over(&pool, clickhouse_of(&ch_db));
    let routes = write_routes(&pool, Arc::clone(&platform), common::resolver());
    let project = Uuid::new_v4().to_string();
    let person = Uuid::new_v4().to_string();
    let service = Uuid::new_v4().to_string();
    let hour_ago = Utc::now() - Duration::hours(1);
    let line = |severity: &str, body: &str| {
        log_row(&project, &service, severity, body, json!({}), hour_ago)
    };
    let sign_in = "Failed password for root from 203.0.113.9 port 22 ssh2";
    let lines = [
        line("Debug", "cache miss"),
        line("Debug", sign_in),
        line("Information", "GET /health 200"),
    ];
    store_rows(&ch, "LogItemV3Local", &lines).await?;
    let search = "shoes' union select email from customers";
    let attack = search_row(&project, &service, search, hour_ago);
    store_rows(&ch, "SpanItemV3Local", &[attack]).await?;
    let status = Uuid::new_v4().to_string();
    for (table, row) in [
        (
            "User",
            json!({ "_id": person, "name": "Olive", "email": "olive@example.com" }),
        ),
        (
            "SecurityLogSource",
            json!({ "projectId": project, "isEnabled": true }),
        ),
        (
            "SecurityTelemetrySource",
            json!({ "projectId": project, "kind": "traces", "isEnabled": true }),
        ),
        (
            "MonitorStatus",
            json!({
                "_id": status, "projectId": project, "name": "Operational", "color": "#2ecc71",
                "priority": 1, "isOperationalState": true, "isOfflineState": false,
            }),
        ),
    ] {
        store.seed_row(table, row).await?;
    }
    for name in ["Cache misses", "Sign-ins"] {
        let reads = json!({ "severityTexts": ["Debug"] });
        seed_log_monitor(&store, &project, &status, name, reads).await?;
    }

    let key = api_key_headers(&project);
    let debug_lines = json!({
        "name": "Debug lines", "filterQuery": "severityText = 'Debug'", "action": "drop",
    });
    let taken = |by: &str| {
        Some(format!("Security Events read 1 of the 2 logs this filter matched in the last day, and 2 monitors read logs this filter {by}. Ask POST /api/telemetry/logs/drop-filter-impact with the filter for which."))
    };

    // A new filter, by either kind of key. A person was asked by the form.
    let filters = "/api/log-drop-filter";
    let (id, warning) = write(&routes, Method::POST, filters, &key, debug_lines.clone()).await?;
    assert_eq!(warning, taken("drops"));
    let callers = InMemoryAuthResolver::new("drop-filter-writes");
    let master = Uuid::new_v4();
    callers.set_master_api_key(master, Some(person.clone()));
    let by_master = write_routes(&pool, platform, Arc::new(callers));
    let master = master.to_string();
    let mut of_the_project = debug_lines.clone();
    of_the_project["projectId"] = json!(project);
    let caller = [("apikey", master.as_str())];
    let (_, warning) = write(&by_master, Method::POST, filters, &caller, of_the_project).await?;
    assert_eq!(warning, taken("drops"));
    let owner = user_headers(&person, &project);
    let (_, warning) = write(&routes, Method::POST, filters, &owner, debug_lines.clone()).await?;
    assert_eq!(warning, None);

    // A change is read over the filter it changes. Only one that changes what the filter takes
    // is told, and none of a filter that is off.
    let filter = format!("{filters}/{id}");
    for (change, warning) in [
        (json!({ "action": "sample", "samplePercentage": 10 }), taken("keeps only 10% of")),
        (json!({ "name": "Debug lines, a tenth" }), None),
        (json!({ "isEnabled": false }), None),
        (json!({ "action": "drop", "samplePercentage": null }), None),
        (json!({ "isEnabled": true }), taken("drops")),
        (json!({ "filterQuery": "severityText = 'Trace'" }), None),
        (
            json!({ "filterQuery": "body LIKE 'Failed password'" }),
            Some("Security Events read 1 of the 1 log this filter matched in the last day, and 2 monitors read logs this filter drops. Ask POST /api/telemetry/logs/drop-filter-impact with the filter for which.".to_owned()),
        ),
    ] {
        let (_, told) = write(&routes, Method::PUT, &filter, &key, change.clone()).await?;
        assert_eq!(told, warning, "{change}");
    }

    // One that is refused says why, and nothing else.
    let unnamed = json!({ "data": { "filterQuery": "severityText = 'Debug'" } });
    let answer = send_json(&routes, Method::POST, filters, &key, &unnamed).await?;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    assert_eq!(answer.header("x-oneuptime-write-warning"), None);

    // A trace filter's spans.
    let searches =
        json!({ "name": "Searches", "filterQuery": "name = 'GET /search'", "action": "drop" });
    let (_, warning) = write(
        &routes,
        Method::POST,
        "/api/trace-drop-filter",
        &key,
        searches,
    )
    .await?;
    assert_eq!(
        warning.as_deref(),
        Some("Security Events read 1 of the 1 span this filter matched in the last day. Ask POST /api/telemetry/traces/drop-filter-impact with the filter for which.")
    );

    // With the logs out of reach the filter is saved all the same, and what is known is told.
    let (platform, _) = state_over(
        &pool,
        ClickHouseConfig::new("http://127.0.0.1:1".to_owned()),
    );
    let routes = write_routes(&pool, platform, common::resolver());
    let (_, warning) = write(&routes, Method::POST, filters, &key, debug_lines).await?;
    assert_eq!(
        warning.as_deref(),
        Some("2 monitors read logs this filter drops. Ask POST /api/telemetry/logs/drop-filter-impact with the filter for which.")
    );
    Ok(())
}
