//! Live PostgreSQL + ClickHouse tests of `Cloud:MoveOffRetiredCloudMetrics` (#14927, Node's
//! `Jobs/Cloud/MoveOffRetiredCloudMetrics`, running the data migrations' `moveAll` with
//! `tellKept: false`), on rows written as the product stores them:
//!
//! - a Pub/Sub monitor of the publish operations reads the messages published, its thresholds
//!   60 times what they were and its formula over the rate divided by 60, and its feed says so;
//! - a query of one response code stays, is still read for by its connection, and the hourly
//!   job tells it nothing;
//! - a Cosmos DB monitor stays while its account reported neither latency, and moves to the one
//!   it reported in ClickHouse - or to the gateway's, for an account of the API for MongoDB -
//!   after which its connection no longer reads the old metric for it;
//! - a row saved while the job read it is never overwritten, and moves at the next run;
//! - a dashboard's chart moves, and an SLO moves with its feed;
//! - the worker runs the job itself, over `ou-workers`' fallback.
//!
//! How each query moves, case by case, is held to Node's own tests in the module's unit tests.

use axum::extract::State;
use axum::routing::post;
use axum::Router;
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::{fresh_pool, UnreadableRows};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::retired_cloud_metrics::job::{
    move_charts_and_slos, move_monitors, MOVE_OFF_RETIRED_CLOUD_METRICS_JOB,
};
use ou_domain_core::retired_cloud_metrics::moves::{
    PUBSUB_MESSAGES_PUBLISHED_METRIC, PUBSUB_PUBLISH_OPERATIONS_METRIC,
};
use ou_domain_core::retired_cloud_metrics::project_reads::{self, CloudRetiredMetricReads};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use ou_testkit::or_skip;
use ou_workers::catalog::{find_job_spec, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::{ExecutorDeps, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TOPIC: &str = r#"{"resource.gcp.resource_type": "pubsub_topic", "resource.project_id": "shop-prod", "resource.topic_id": "orders"}"#;
const COSMOS_ID: &str = "/subscriptions/3f2b8c1e-5a6d-4e7f-9a0b-1c2d3e4f5a6b/resourceGroups/rg-prod/providers/Microsoft.DocumentDB/databaseAccounts/orders-db";
const COSMOS_LATENCY: &str = "azure_serversidelatency_average";
/// `BrandColors.Gray500`: a monitor's or an SLO's feed item of a move.
const GRAY_500: &str = "#6b7280";
/// `BrandColors.Yellow500`: of a query that stays.
const YELLOW_500: &str = "#ffbf53";

fn topic() -> Value {
    serde_json::from_str(TOPIC).unwrap_or_default()
}

fn cosmos_account() -> Value {
    json!({ "azuremonitor.resource_id": COSMOS_ID })
}

/// The stores a job is given, ClickHouse among them when there is one.
fn deps_of(pool: &PgPool, clickhouse: Option<ClickHouseClient>) -> ExecutorDeps {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    );
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(100)),
    );
    match clickhouse {
        Some(clickhouse) => deps.with_clickhouse(clickhouse),
        None => deps,
    }
}

/// Runs the job as the worker does: `ou-workers`' executors, then `ou-domain-core`'s, which
/// take it over by name.
async fn run_job(deps: &ExecutorDeps) -> TestResult<Result<JobExecutionResult, HandlerError>> {
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_core::register_executors(&mut registry, deps);
    let spec = find_job_spec(MOVE_OFF_RETIRED_CLOUD_METRICS_JOB, false)
        .ok_or("the catalog has the job")?;
    assert!(
        registry.runs(spec),
        "the job is run, not refused as not ported"
    );
    assert_eq!(spec.timeout_ms, 30 * 60 * 1000, "Node's thirty minutes");
    let ctx = WorkerJobContext::new(
        MOVE_OFF_RETIRED_CLOUD_METRICS_JOB,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let result = registry.resolve(spec).execute(spec, &ctx).await;
    assert_eq!(
        stub.execution_count(MOVE_OFF_RETIRED_CLOUD_METRICS_JOB),
        0,
        "the stub ran"
    );
    Ok(result)
}

/// A project, and the status its monitors start in.
async fn seed_project(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#,
    )
    .bind(project_id)
    .bind("Retired metrics")
    .bind(format!("p-{}", project_id.simple()))
    .execute(pool)
    .await?;
    let status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#10b981', 1, TRUE) RETURNING _id"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    Ok((project_id, status_id))
}

/// A query config, as the monitor form and the chart store one.
fn query(variable: &str, metric_name: &str, attributes: Value, group_by: &[&str]) -> Value {
    json!({
        "metricAliasData": { "metricVariable": variable, "title": "Published", "legendUnit": "1/s" },
        "metricQueryData": {
            "filterData": { "metricName": metric_name, "attributes": attributes, "aggegationType": "Avg" },
            "groupByAttributeKeys": group_by,
        },
    })
}

fn criteria_filter(alias: &str, filter_type: &str, value: Value) -> Value {
    json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "value": value,
        "metricMonitorOptions": { "metricAlias": alias, "metricAggregationType": "Any Value" },
    })
}

/// Monitor steps as the database holds them: one Metrics step, its queries and formulas,
/// and a criteria pair on `alias` - fires at or above `threshold`, clears under it.
fn monitor_steps(queries: Vec<Value>, formulas: Vec<Value>, alias: &str, threshold: f64) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": { "_type": "ObjectID", "value": Uuid::nil().to_string() },
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "metricMonitor": {
                        "metricViewConfig": { "queryConfigs": queries, "formulaConfigs": formulas },
                        "rollingTime": "Past 15 Minutes",
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                { "_type": "MonitorCriteriaInstance", "value": {
                                    "id": "offline", "filterCondition": "Any",
                                    "filters": [criteria_filter(alias, "Greater Than Or Equal To", json!(threshold))],
                                } },
                                { "_type": "MonitorCriteriaInstance", "value": {
                                    "id": "online", "filterCondition": "Any",
                                    "filters": [criteria_filter(alias, "Less Than", json!(threshold))],
                                } },
                            ],
                        },
                    },
                },
            }],
        },
    })
}

async fn seed_monitor(
    pool: &PgPool,
    (project_id, status_id): (Uuid, Uuid),
    monitor_type: &str,
    steps: &Value,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'Orders', $3, $4, $5, $6)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("m-{}", id.simple()))
    .bind(monitor_type)
    .bind(status_id)
    .bind(steps)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn steps_of(pool: &PgPool, monitor_id: Uuid) -> TestResult<Value> {
    Ok(
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .fetch_one(pool)
            .await?,
    )
}

fn first_step(steps: &Value) -> &Value {
    &steps["value"]["monitorStepsInstanceArray"][0]["value"]
}

fn metric_of(steps: &Value) -> &Value {
    &first_step(steps)["metricMonitor"]["metricViewConfig"]["queryConfigs"][0]["metricQueryData"]
        ["filterData"]["metricName"]
}

fn thresholds_of(steps: &Value) -> Vec<Value> {
    first_step(steps)["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|instance| instance["value"]["filters"][0]["value"].clone())
        .collect()
}

/// A feed's items of one record, oldest first: their event type, colour and words.
async fn feed_of(
    pool: &PgPool,
    table: &str,
    record_column: &str,
    event_column: &str,
    record_id: Uuid,
) -> TestResult<Vec<(String, String, String)>> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{event_column}", "displayColor", "feedInfoInMarkdown" FROM "{table}" WHERE "{record_column}" = $1 ORDER BY "createdAt" ASC"#
    )))
    .bind(record_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

async fn monitor_feed(
    pool: &PgPool,
    monitor_id: Uuid,
) -> TestResult<Vec<(String, String, String)>> {
    feed_of(
        pool,
        "MonitorFeed",
        "monitorId",
        "monitorFeedEventType",
        monitor_id,
    )
    .await
}

/// Points of `name` for the Cosmos DB account, in `MetricItemV3`.
async fn insert_points(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    name: &str,
    count: i64,
) -> TestResult {
    let now = Utc::now();
    let body = (1..=count)
        .map(|minutes_ago| {
            let at = now - Duration::minutes(minutes_ago);
            json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": "",
                "primaryEntityType": "CloudResource",
                "name": name,
                "metricPointType": "Gauge",
                "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
                "attributes": cosmos_account(),
                "attributeKeys": ["azuremonitor.resource_id"],
                "value": 12.0,
                "retentionDate": (at + Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", body.as_bytes())
        .await?;
    Ok(())
}

fn cosmos_steps() -> Value {
    monitor_steps(
        vec![query("latency", COSMOS_LATENCY, cosmos_account(), &[])],
        vec![],
        "latency",
        50.0,
    )
}

#[tokio::test]
async fn a_pub_sub_monitor_reads_the_messages_published_and_its_feed_says_what_changed(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let steps = monitor_steps(
        vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC, topic(), &[])],
        vec![json!({
            "metricAliasData": { "metricVariable": "f", "title": "Share" },
            "metricFormulaData": { "metricFormula": "$a * 100" },
        })],
        "a",
        5.0,
    );
    let monitor = seed_monitor(&pool, project, "Metrics", &steps).await?;
    // A monitor of another type is no Metrics monitor: left alone.
    let logs = seed_monitor(&pool, project, "Logs", &steps).await?;
    let unreadable = UnreadableRows::that_nobody_reads_whole(&pool).await?;
    let deps = deps_of(&pool, None);

    let result = run_job(&deps).await??;
    assert_eq!(result.records_processed, 1, "{}", result.summary);

    let moved = steps_of(&pool, monitor).await?;
    assert_eq!(metric_of(&moved), PUBSUB_MESSAGES_PUBLISHED_METRIC);
    assert_eq!(thresholds_of(&moved), vec![json!(300), json!(300)]);
    assert_eq!(
        first_step(&moved)["metricMonitor"]["metricViewConfig"]["formulaConfigs"][0]
            ["metricFormulaData"]["metricFormula"],
        "($a / 60) * 100"
    );
    // A rate's unit is no count's.
    assert_eq!(
        first_step(&moved)["metricMonitor"]["metricViewConfig"]["queryConfigs"][0]
            ["metricAliasData"]
            .get("legendUnit"),
        None
    );
    assert_eq!(
        monitor_feed(&pool, monitor).await?,
        vec![(
            "MonitorUpdated".to_string(),
            GRAY_500.to_string(),
            [
                "📊 **This monitor now reads what replaces a metric its cloud deprecates.**",
                "",
                "Google deprecates `pubsub.googleapis.com/topic/send_message_operation_count`, a Pub/Sub topic's publish operations, which OneUptime read as a rate a second. This monitor now reads `pubsub.googleapis.com/topic/message_sizes_count`, the messages the topic published, a minute at a time, so it fires when it did. Each threshold compared with it is 60 times what it was (5 is now 300, 5 is now 300). A formula over it reads it divided by 60: `($a / 60) * 100`.",
                "",
                "Review its criteria: its thresholds were set against the metric it read before.",
            ]
            .join("\n"),
        )]
    );
    assert_eq!(steps_of(&pool, logs).await?, steps);
    assert!(monitor_feed(&pool, logs).await?.is_empty());

    // Moved once: the next hour finds nothing to move, and says nothing.
    let again = run_job(&deps).await??;
    assert_eq!(again.records_processed, 0, "{}", again.summary);
    assert_eq!(monitor_feed(&pool, monitor).await?.len(), 1);
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_query_of_one_response_code_stays_is_still_read_for_and_the_hourly_job_tells_it_nothing(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let steps = monitor_steps(
        vec![query(
            "a",
            PUBSUB_PUBLISH_OPERATIONS_METRIC,
            topic(),
            &["response_code"],
        )],
        vec![],
        "a",
        5.0,
    );
    let monitor = seed_monitor(&pool, project, "Metrics", &steps).await?;
    let deps = deps_of(&pool, None);

    for _ in 0..2 {
        let result = run_job(&deps).await??;
        assert_eq!(result.records_processed, 0, "{}", result.summary);
    }
    assert_eq!(steps_of(&pool, monitor).await?, steps);
    assert!(monitor_feed(&pool, monitor).await?.is_empty());

    // Its connection keeps reading the publish operations of its topic, and only of it.
    let reads = CloudRetiredMetricReads::new()
        .find(&pool, project.0, Some("gcp"), Utc::now())
        .await?;
    assert_eq!(
        reads
            .iter()
            .map(|read| (
                read.scope.as_str(),
                read.name.as_str(),
                read.resource_labels.clone()
            ))
            .collect::<Vec<_>>(),
        vec![(
            "resource",
            PUBSUB_PUBLISH_OPERATIONS_METRIC,
            Some(BTreeMap::from([
                ("project_id".to_string(), "shop-prod".to_string()),
                ("topic_id".to_string(), "orders".to_string()),
            ])),
        )]
    );
    // An Azure connection of the project reads nothing for it.
    assert!(CloudRetiredMetricReads::new()
        .find(&pool, project.0, Some("azure"), Utc::now())
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn a_cosmos_db_monitor_moves_to_the_latency_its_account_reported_once_it_reports_one(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let project = seed_project(&pool).await?;
    let monitor = seed_monitor(&pool, project, "Metrics", &cosmos_steps()).await?;
    let deps = deps_of(&pool, Some(clickhouse.clone()));
    let now = Utc::now();

    // While the account reported neither latency, its connection reads ServerSideLatency of it.
    let kept = project_reads::shared()
        .find(&pool, project.0, Some("azure"), now)
        .await?;
    assert_eq!(
        kept.iter()
            .map(|read| (
                read.scope.as_str(),
                read.name.as_str(),
                read.aggregation.as_str(),
                read.azure_resource_id.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![("resource", "ServerSideLatency", "Average", Some(COSMOS_ID))]
    );

    // An hour on, still no latency: nothing moves, and nothing is said.
    let result = run_job(&deps).await??;
    assert_eq!(result.records_processed, 0, "{}", result.summary);
    assert_eq!(steps_of(&pool, monitor).await?, cosmos_steps());
    assert!(monitor_feed(&pool, monitor).await?.is_empty());

    // The account takes traffic through the gateway, and a little directly.
    insert_points(
        &clickhouse,
        project.0,
        "azure_serversidelatencygateway_average",
        3,
    )
    .await?;
    insert_points(
        &clickhouse,
        project.0,
        "azure_serversidelatencydirect_average",
        1,
    )
    .await?;
    // Another project's points of the same account are not its own.
    insert_points(
        &clickhouse,
        Uuid::new_v4(),
        "azure_serversidelatencydirect_average",
        9,
    )
    .await?;

    let result = run_job(&deps).await??;
    assert_eq!(result.records_processed, 1, "{}", result.summary);
    let moved = steps_of(&pool, monitor).await?;
    assert_eq!(metric_of(&moved), "azure_serversidelatencygateway_average");
    // Milliseconds both: its thresholds stay.
    assert_eq!(thresholds_of(&moved), vec![json!(50.0), json!(50.0)]);
    let feed = monitor_feed(&pool, monitor).await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(
        (feed[0].0.as_str(), feed[0].1.as_str()),
        ("MonitorUpdated", GRAY_500)
    );
    assert!(feed[0].2.contains("This monitor now reads `azure_serversidelatencygateway_average`, the latency of the account's requests in gateway mode, which it reports. Its thresholds are as they were: both are in milliseconds. The account reported `azure_serversidelatencydirect_average` too: its clients in the other mode are no longer read here, so add a criteria on it if they matter."), "{}", feed[0].2);

    // Its project's reads were forgotten by the move: the old metric is read for it no more,
    // within the ten minutes they were kept for.
    assert!(project_reads::shared()
        .find(&pool, project.0, Some("azure"), now)
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn an_account_of_the_api_for_mongo_db_moves_to_the_gateway_by_its_kind() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let project = seed_project(&pool).await?;
    let monitor = seed_monitor(&pool, project, "Metrics", &cosmos_steps()).await?;
    // The account's own row, by the identifier its metrics name it by.
    let attributes = BTreeMap::from([(
        "azuremonitor.resource_id".to_string(),
        COSMOS_ID.to_string(),
    )]);
    let identifier = MonitoredResource::of(COSMOS_LATENCY, &attributes)
        .ok_or("the account is a monitored resource")?
        .identifier();
    sqlx::query(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier", "cloudProperties")
           VALUES (1, $1, 'orders-db', $2, $3, $4)"#,
    )
    .bind(project.0)
    .bind(format!("r-{}", Uuid::new_v4().simple()))
    .bind(&identifier)
    .bind(json!({ "kind": "MongoDB" }))
    .execute(&pool)
    .await?;
    let deps = deps_of(&pool, Some(clickhouse));

    let counts = move_monitors(&deps, Utc::now(), false).await?;
    assert_eq!((counts.moved, counts.kept, counts.failed), (1, 0, 0));
    assert_eq!(
        metric_of(&steps_of(&pool, monitor).await?),
        "azure_serversidelatencygateway_average"
    );
    Ok(())
}

/// A ClickHouse that answers what a Cosmos DB account reported, and - while asked to - saves
/// the monitor meanwhile, as a person editing it would.
#[derive(Clone)]
struct SavingClickHouse {
    pool: PgPool,
    monitor: Uuid,
    save_meanwhile: Arc<AtomicBool>,
}

async fn answer(State(state): State<SavingClickHouse>, body: String) -> String {
    if !body.contains("count() AS points") {
        return String::new();
    }
    if state.save_meanwhile.load(Ordering::SeqCst) {
        let _ = sqlx::query(
            r#"UPDATE "Monitor" SET "monitorSteps" = jsonb_set("monitorSteps", '{value,monitorStepsInstanceArray,0,value,id}', '"edited"') WHERE "_id" = $1"#,
        )
        .bind(state.monitor)
        .execute(&state.pool)
        .await;
    }
    json!({ "name": "azure_serversidelatencydirect_average", "points": "12" }).to_string()
}

#[tokio::test]
async fn a_monitor_saved_while_the_job_read_it_is_never_overwritten_and_moves_at_the_next_run(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let monitor = seed_monitor(&pool, project, "Metrics", &cosmos_steps()).await?;
    let save_meanwhile = Arc::new(AtomicBool::new(true));
    let app = Router::new()
        .route("/", post(answer))
        .fallback(post(answer))
        .with_state(SavingClickHouse {
            pool: pool.clone(),
            monitor,
            save_meanwhile: Arc::clone(&save_meanwhile),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{address}")))?;
    let deps = deps_of(&pool, Some(clickhouse));

    let result = run_job(&deps).await??;
    assert_eq!(result.records_processed, 0, "{}", result.summary);
    let saved = steps_of(&pool, monitor).await?;
    // The person's save stands, on the metric it read.
    assert_eq!(first_step(&saved)["id"], "edited");
    assert_eq!(metric_of(&saved), COSMOS_LATENCY);
    assert!(monitor_feed(&pool, monitor).await?.is_empty());

    save_meanwhile.store(false, Ordering::SeqCst);
    let result = run_job(&deps).await??;
    assert_eq!(result.records_processed, 1, "{}", result.summary);
    let moved = steps_of(&pool, monitor).await?;
    assert_eq!(first_step(&moved)["id"], "edited");
    assert_eq!(metric_of(&moved), "azure_serversidelatencydirect_average");
    assert_eq!(monitor_feed(&pool, monitor).await?.len(), 1);
    Ok(())
}

async fn seed_dashboard(
    pool: &PgPool,
    project_id: Uuid,
    config: &Value,
    deleted: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", version, "projectId", name, slug, "dashboardViewConfig", "deletedAt")
           VALUES ($1, 1, $2, 'Orders', $3, $4, $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("d-{}", id.simple()))
    .bind(config)
    .bind(deleted.then(Utc::now))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_slo(pool: &PgPool, project_id: Uuid, config: &Value) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", version, "projectId", name, slug, "targetPercentage", "sliType", "metricQueryConfig")
           VALUES ($1, 1, $2, 'Orders published', $3, 99.9, 'Metric', $4)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("s-{}", id.simple()))
    .bind(config)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn column_of(pool: &PgPool, table: &str, column: &str, id: Uuid) -> TestResult<Value> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{column}" FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(id)
    .fetch_one(pool)
    .await?)
}

fn chart_board(warning_threshold: f64) -> Value {
    let mut chart_query = query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC, topic(), &[]);
    chart_query["metricAliasData"]["legendUnit"] = json!("/s");
    chart_query["warningThreshold"] = json!(warning_threshold);
    json!({
        "_type": "DashboardViewConfig",
        "heightInDashboardUnits": 6,
        "components": [{
            "_type": "DashboardComponent",
            "componentType": "Chart",
            "arguments": { "chartTitle": "Orders published", "metricQueryConfigs": [chart_query] },
        }],
    })
}

#[tokio::test]
async fn a_dashboard_s_chart_moves_and_an_slo_moves_with_its_feed() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (project_id, _) = seed_project(&pool).await?;
    let dashboard = seed_dashboard(&pool, project_id, &chart_board(3.0), false).await?;
    // A deleted dashboard is nobody's to move.
    let deleted = seed_dashboard(&pool, project_id, &chart_board(3.0), true).await?;
    let histogram = seed_slo(
        &pool,
        project_id,
        &json!({ "metricName": PUBSUB_PUBLISH_OPERATIONS_METRIC, "kind": "Histogram", "goodAtOrUnder": 2 }),
    )
    .await?;
    let one_code = json!({
        "metricName": PUBSUB_PUBLISH_OPERATIONS_METRIC,
        "kind": "Counter",
        "goodFilter": "@response_code:success",
    });
    let counter = seed_slo(&pool, project_id, &one_code).await?;
    let unreadable = UnreadableRows::that_nobody_reads_whole(&pool).await?;
    let deps = deps_of(&pool, None);

    let result = run_job(&deps).await??;
    assert_eq!(result.records_processed, 2, "{}", result.summary);

    let board = column_of(&pool, "Dashboard", "dashboardViewConfig", dashboard).await?;
    let chart = &board["components"][0]["arguments"];
    let moved = &chart["metricQueryConfigs"][0];
    assert_eq!(
        moved["metricQueryData"]["filterData"]["metricName"],
        PUBSUB_MESSAGES_PUBLISHED_METRIC
    );
    assert_eq!(moved["warningThreshold"], 180);
    // Its legend's per-second unit is dropped with the rate.
    assert_eq!(moved["metricAliasData"].get("legendUnit"), None);
    assert_eq!(chart["chartTitle"], "Orders published");
    assert_eq!(
        column_of(&pool, "Dashboard", "dashboardViewConfig", deleted).await?,
        chart_board(3.0)
    );

    assert_eq!(
        column_of(
            &pool,
            "ServiceLevelObjective",
            "metricQueryConfig",
            histogram
        )
        .await?,
        json!({ "metricName": PUBSUB_MESSAGES_PUBLISHED_METRIC, "kind": "Histogram", "goodAtOrUnder": 120 })
    );
    let slo_feed = |id| {
        feed_of(
            &pool,
            "ServiceLevelObjectiveFeed",
            "serviceLevelObjectiveId",
            "serviceLevelObjectiveFeedEventType",
            id,
        )
    };
    assert_eq!(
        slo_feed(histogram).await?,
        vec![(
            "ServiceLevelObjectiveUpdated".to_string(),
            GRAY_500.to_string(),
            [
                "📊 **This SLO now counts what replaces a metric its cloud deprecates.**",
                "",
                "`pubsub.googleapis.com/topic/send_message_operation_count` is now `pubsub.googleapis.com/topic/message_sizes_count`. Its good value is 60 times what it was (2 is now 120): the publish operations were a rate a second, the messages published a count a minute. Review its settings.",
            ]
            .join("\n"),
        )]
    );
    // One of a response code stays, and the hourly job tells it nothing.
    assert_eq!(
        column_of(&pool, "ServiceLevelObjective", "metricQueryConfig", counter).await?,
        one_code
    );
    assert!(slo_feed(counter).await?.is_empty());

    // As the data migration told it once: why it stays, and what to count instead.
    let counts = move_charts_and_slos(&deps, Utc::now(), true).await?;
    assert_eq!((counts.slos.moved, counts.slos.kept), (0, 1));
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());
    assert_eq!(
        slo_feed(counter).await?,
        vec![(
            "ServiceLevelObjectiveUpdated".to_string(),
            YELLOW_500.to_string(),
            [
                "⚠️ **This SLO counts a metric its cloud deprecates.**",
                "",
                "`pubsub.googleapis.com/topic/send_message_operation_count` is left as it is: its filter names a response code, which what replaces it does not have. Choose `pubsub.googleapis.com/topic/message_sizes_count` instead in its settings.",
            ]
            .join("\n"),
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_read_of_what_an_account_reported_leaves_its_monitor_and_moves_the_next(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let cosmos = seed_monitor(&pool, project, "Metrics", &cosmos_steps()).await?;
    let pub_sub = seed_monitor(
        &pool,
        project,
        "Metrics",
        &monitor_steps(
            vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC, topic(), &[])],
            vec![],
            "a",
            1.0,
        ),
    )
    .await?;
    // A metric store that cannot be reached.
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
    let deps = deps_of(&pool, Some(clickhouse));

    let result = run_job(&deps).await??;
    assert_eq!(result.records_processed, 1, "{}", result.summary);
    assert_eq!(steps_of(&pool, cosmos).await?, cosmos_steps());
    assert!(monitor_feed(&pool, cosmos).await?.is_empty());
    assert_eq!(
        metric_of(&steps_of(&pool, pub_sub).await?),
        PUBSUB_MESSAGES_PUBLISHED_METRIC
    );
    Ok(())
}

#[tokio::test]
async fn a_page_of_monitors_is_read_after_the_last_one_and_every_page_is_moved() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let steps = monitor_steps(
        vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC, topic(), &[])],
        vec![],
        "a",
        1.0,
    );
    let total: u64 = 502;
    for _ in 0..total {
        seed_monitor(&pool, project, "Metrics", &steps).await?;
    }
    let result = run_job(&deps_of(&pool, None)).await??;
    assert_eq!(result.records_processed, total, "{}", result.summary);
    let left: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "Monitor" WHERE "monitorSteps"::text LIKE '%send_message_operation_count%'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, 0);
    let told: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "MonitorFeed""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(u64::try_from(told)?, total);
    Ok(())
}

/// Each monitor and each dashboard is read at its turn: many large ones together may be more than
/// fits into memory.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn large_monitors_and_dashboards_are_moved_one_at_a_time() -> TestResult {
    const OF_EACH: u64 = 12;
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let queries = vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC, topic(), &[])];
    let steps = monitor_steps(queries, vec![], "a", 1.0);
    let deps = deps_of(&pool, None);
    // The first round makes ready what is needed once.
    for (large, notes, most_mib) in [
        ("Monitor", 1, u64::MAX),
        ("Monitor", 25_000, 100),
        ("Dashboard", 1, u64::MAX),
        ("Dashboard", 25_000, 100),
    ] {
        let column = if large == "Monitor" {
            "monitorSteps"
        } else {
            "dashboardViewConfig"
        };
        for _ in 0..OF_EACH {
            if large == "Monitor" {
                seed_monitor(&pool, project, "Metrics", &steps).await?;
            } else {
                seed_dashboard(&pool, project.0, &chart_board(3.0), false).await?;
            }
        }
        // Small objects take many times more memory than text.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{large}" SET "{column}" = "{column}" || jsonb_build_object(
                   'notes', (SELECT jsonb_agg('{{"": 0}}'::jsonb) FROM generate_series(1, $1)))
               WHERE "{column}"::text LIKE '%send_message_operation_count%'"#
        )))
        .bind(notes)
        .execute(&pool)
        .await?;

        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        let result = run_job(&deps).await??;
        let grown = (ou_testkit::most_memory_kb()? - before) / 1024;
        assert_eq!(result.records_processed, OF_EACH, "{}", result.summary);
        assert!(grown < most_mib, "{large}: {grown} MiB");
    }
    Ok(())
}

#[tokio::test]
async fn a_failure_of_the_monitors_move_holds_the_dashboards_back_nowhere_and_the_run_fails(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (project_id, _) = seed_project(&pool).await?;
    let dashboard = seed_dashboard(&pool, project_id, &chart_board(3.0), false).await?;
    // The monitors cannot be read.
    sqlx::query(r#"ALTER TABLE "Monitor" RENAME COLUMN "monitorSteps" TO "monitorStepsGone""#)
        .execute(&pool)
        .await?;

    let refused = run_job(&deps_of(&pool, None))
        .await?
        .err()
        .ok_or("the run fails")?;
    assert!(
        refused
            .to_string()
            .contains("the monitors could not be read"),
        "{refused}"
    );
    let board = column_of(&pool, "Dashboard", "dashboardViewConfig", dashboard).await?;
    assert_eq!(
        board["components"][0]["arguments"]["metricQueryConfigs"][0]["metricQueryData"]
            ["filterData"]["metricName"],
        PUBSUB_MESSAGES_PUBLISHED_METRIC
    );
    Ok(())
}

#[tokio::test]
async fn the_latency_an_account_s_last_read_kept_counts_as_one_it_reported() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let project = seed_project(&pool).await?;
    let monitor = seed_monitor(&pool, project, "Metrics", &cosmos_steps()).await?;
    let attributes = BTreeMap::from([(
        "azuremonitor.resource_id".to_string(),
        COSMOS_ID.to_string(),
    )]);
    let identifier = MonitoredResource::of(COSMOS_LATENCY, &attributes)
        .ok_or("the account is a monitored resource")?
        .identifier();
    // No point in ClickHouse: only the reading its row kept at the connection's last read.
    sqlx::query(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier", "cloudReadings", "cloudProperties")
           VALUES (1, $1, 'orders-db', $2, $3, $4, $5)"#,
    )
    .bind(project.0)
    .bind(format!("r-{}", Uuid::new_v4().simple()))
    .bind(&identifier)
    .bind(json!({ "serversidelatencydirect": { "value": 12, "time": "2026-11-19T11:50:00.000Z" } }))
    .bind(json!({ "kind": "GlobalDocumentDB" }))
    .execute(&pool)
    .await?;
    let deps = deps_of(&pool, Some(clickhouse));

    let counts = move_monitors(&deps, Utc::now(), false).await?;
    assert_eq!((counts.moved, counts.kept, counts.failed), (1, 0, 0));
    assert_eq!(
        metric_of(&steps_of(&pool, monitor).await?),
        "azure_serversidelatencydirect_average"
    );
    Ok(())
}

#[tokio::test]
async fn a_soft_deleted_monitor_is_not_rewritten_or_fed() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?;
    let steps = monitor_steps(
        vec![query("a", PUBSUB_PUBLISH_OPERATIONS_METRIC, topic(), &[])],
        vec![],
        "a",
        5.0,
    );
    let active = seed_monitor(&pool, project, "Metrics", &steps).await?;
    let deleted = seed_monitor(&pool, project, "Metrics", &steps).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&pool)
        .await?;
    let deps = deps_of(&pool, None);

    let counts = move_monitors(&deps, Utc::now(), false).await?;
    assert_eq!((counts.moved, counts.kept, counts.failed), (1, 0, 0));
    assert_eq!(
        metric_of(&steps_of(&pool, active).await?),
        PUBSUB_MESSAGES_PUBLISHED_METRIC
    );
    // Soft-deleted monitor must stay untouched and emit no MonitorFeed item.
    assert_eq!(
        metric_of(&steps_of(&pool, deleted).await?),
        PUBSUB_PUBLISH_OPERATIONS_METRIC
    );
    assert!(monitor_feed(&pool, deleted).await?.is_empty());
    Ok(())
}
