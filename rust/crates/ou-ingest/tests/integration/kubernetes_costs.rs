//! What the agent that prices a Kubernetes cluster reports, stored in a ClickHouse table and a
//! PostgreSQL database of the test's own (#17140): as Node stored the same reports, an hour once
//! whoever sends it and however many servers take it in, and under the key the cluster's other
//! telemetry is found by.

use crate::logged::Logged;
use crate::otlp_service::Pipeline;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::{TimeDelta, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::fresh_pool;
use ou_ingest::auth::{MemoryIngestBuffer, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::kubernetes_cost::KubernetesCostTable;
use ou_ingest::otlp_bridge::materialize_otlp_metrics_to_json;
use ou_ingest::secondary;
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::metric_catalog::MetricTypeEntry;
use ou_telemetry::otlp_codec::decode_metrics_json;
use ou_telemetry::otlp_http::ProjectPipelineConfig;
use ou_telemetry::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceStore,
};
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const COSTS: &str = "KubernetesCostAllocationV1";
const METRICS: &str = "MetricItemV3";
const KEY: &str = "cost-agent";

/// The project and the cluster of the reports in the fixture.
const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const CLUSTER: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);

/// What the project's catalog of metrics is told.
#[derive(Default)]
struct Catalog(Mutex<Vec<MetricTypeEntry>>);

#[async_trait]
impl TelemetryServiceStore for Catalog {
    async fn find_service(
        &self,
        _project_id: &str,
        _service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(None)
    }

    async fn create_service(
        &self,
        _project_id: &str,
        _service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Ok(ServiceResolution {
            service_id: Uuid::nil().to_string(),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        })
    }

    async fn index_metrics(&self, _project_id: &str, metrics: &[MetricTypeEntry]) {
        self.0.lock().extend_from_slice(metrics);
    }
}

/// A server that takes in the reports of a project's agents.
struct Server {
    app: axum::Router,
    /// What it writes beside the costs.
    written: Arc<MemoryIngestBuffer>,
    catalog: Arc<Catalog>,
    pipeline: Pipeline,
}

impl Server {
    /// One over `pool` and the costs of `table`. Its project keeps what it is sent for nine days,
    /// metrics for four.
    fn over(pool: &PgPool, project: Uuid, table: KubernetesCostTable) -> TestResult<Self> {
        let catalog = Arc::new(Catalog::default());
        let pipeline = Pipeline::over(Arc::clone(&catalog) as _)?;
        pipeline.projects.set_config(
            project.to_string(),
            ProjectPipelineConfig {
                retention_days: 9,
                project_retention_config: Some(json!({ "metrics": { "default": 4 } })),
                ..ProjectPipelineConfig::default()
            },
        );
        let (mut state, keys, written, _, _) = TelemetryState::in_memory();
        keys.upsert_key(TelemetryKeyPolicy::server("k1", project.to_string(), KEY));
        state.pg_pool = Some(pool.clone());
        let state = state
            .with_otlp_service(Arc::clone(&pipeline.service))
            .with_kubernetes_costs(table);
        Ok(Self {
            app: secondary::router(state),
            written,
            catalog,
            pipeline,
        })
    }

    /// What `report` is answered, and after how many seconds it may be sent again.
    async fn send(&self, report: &Value) -> TestResult<(StatusCode, Option<String>)> {
        let request = Request::post("/kubernetes-cost/ingest")
            .header("x-oneuptime-token", KEY)
            .header("content-type", "application/json")
            .body(Body::from(report.to_string()))?;
        let answer = self.app.clone().oneshot(request).await?;
        let again = answer.headers().get(header::RETRY_AFTER);
        let again = again.and_then(|after| after.to_str().ok()?.parse().ok());
        Ok((answer.status(), again))
    }

    /// The metrics written since they were last asked for.
    fn metrics(&self) -> Vec<Value> {
        let metrics = self.written.rows_for_table(METRICS);
        self.written.clear();
        metrics
    }

    /// What the catalog was told since it was last asked.
    fn catalog(&self) -> Vec<Value> {
        std::mem::take(&mut *self.catalog.0.lock())
            .into_iter()
            .map(|metric| {
                json!({
                    "name": metric.name,
                    "description": metric.description,
                    "unit": metric.unit,
                    "aggregationTemporality": metric.aggregation_temporality,
                    "isMonotonic": metric.is_monotonic,
                })
            })
            .collect()
    }
}

async fn add_project(pool: &PgPool, project: Uuid) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
    )
    .bind(project)
    .bind(format!("shop-{project}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn add_cluster(pool: &PgPool, project: Uuid, cluster: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster"
           ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, $3, $4, $3)"#,
    )
    .bind(cluster)
    .bind(project)
    .bind(name)
    .bind(format!("cluster-{cluster}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn stored(clickhouse: &ClickHouseClient) -> TestResult<Vec<Value>> {
    let rows = clickhouse
        .execute(&format!("SELECT * FROM {COSTS} FORMAT JSONEachRow"))
        .await?;
    Ok(rows
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

/// `rows` as they are compared, in an order of their own: without what is made anew for each, the
/// column that ClickHouse makes of the attributes, and what `says_nothing`, times to the second,
/// and numbers to nine digits, for sums are rounded where they are added up.
fn comparable(
    rows: &[Value],
    says_nothing: impl Fn(&Value) -> bool,
) -> Vec<BTreeMap<String, String>> {
    let text = |name: &str, value: &Value| match value {
        Value::Number(number) => format!("{:.8e}", number.as_f64().unwrap_or(f64::NAN)),
        Value::String(time) if name.starts_with("window") => time.chars().take(19).collect(),
        Value::Array(parts) => {
            let mut parts: Vec<String> = parts.iter().map(Value::to_string).collect();
            parts.sort();
            parts.join(",")
        }
        value => value.to_string(),
    };
    let mut rows: Vec<BTreeMap<String, String>> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|row| {
            row.iter()
                .filter(|(name, value)| {
                    !matches!(name.as_str(), "_id" | "createdAt" | "attributeKeys")
                        && !says_nothing(value)
                })
                .map(|(name, value)| (name.clone(), text(name, value)))
                .collect()
        })
        .collect();
    rows.sort();
    rows
}

/// Whether a column of the table holds what it holds of a row that says nothing of it, as the
/// fixture leaves it out.
fn is_default(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(parts) => parts.is_empty(),
        Value::Object(parts) => parts.is_empty(),
        Value::Bool(true) => false,
    }
}

/// Whether a metric does not have this, as the fixture leaves it out.
fn is_absent(value: &Value) -> bool {
    value.is_null() || value.as_array().is_some_and(Vec::is_empty)
}

/// Each story of the fixture is a cluster's, told by its agent's reports: of each the rows, the
/// metrics and the catalog's entries Node stored, the hours sent again and corrected among them.
#[tokio::test]
async fn a_clusters_costs_are_stored_as_node_stored_them() -> TestResult {
    keep_fixed_times();
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&[COSTS]).await?);
    // They stay for the test although they are kept for nine days.
    clickhouse
        .execute(&format!("SYSTEM STOP TTL MERGES {COSTS}Local"))
        .await?;
    add_project(&pool, PROJECT).await?;
    add_cluster(&pool, PROJECT, CLUSTER, "prod-eu").await?;
    let table = KubernetesCostTable::new(&clickhouse, Semaphore::from_backend(None));
    let server = Server::over(&pool, PROJECT, table)?;

    let stories: Vec<Value> =
        serde_json::from_str(include_str!("../fixtures/node_kubernetes_costs.json"))?;
    assert_eq!(stories.len(), 12);
    for story in &stories {
        clickhouse
            .execute(&format!("TRUNCATE TABLE {COSTS}Local"))
            .await?;
        let mut seen = HashSet::new();
        let mut known = Vec::new();
        let steps = story["steps"].as_array().ok_or("a story without steps")?;
        for (step, sent) in steps.iter().enumerate() {
            let at = format!("{}, report {}", story["name"], step + 1);
            assert_eq!(
                server.send(&sent["report"]).await?,
                (StatusCode::OK, None),
                "{at}"
            );
            let mut rows = stored(&clickhouse).await?;
            rows.retain(|row| seen.insert(row["_id"].to_string()));
            let (metrics, catalog) = (server.metrics(), server.catalog());
            let node = &sent["node"];
            if let Some(expected) = node["rows"].as_array() {
                assert_eq!(
                    comparable(&rows, is_default),
                    comparable(expected, is_default),
                    "the rows of {at}"
                );
            }
            if let Some(expected) = node["metrics"].as_array() {
                assert_eq!(
                    comparable(&metrics, is_absent),
                    comparable(expected, is_absent),
                    "the metrics of {at}"
                );
            }
            if let Some(expected) = node["catalog"].as_array() {
                let told = comparable(&catalog, is_absent);
                let expected = comparable(expected, is_absent);
                // Node told the catalog of a currency's metrics once. Here it is told with each
                // report that has any, and passes over what it knows.
                let is_known = expected.is_empty() && !metrics.is_empty() && told == known;
                assert!(
                    told == expected || is_known,
                    "the catalog of {at}: {told:?}, not {expected:?}"
                );
                if !told.is_empty() {
                    known = told;
                }
            }
        }
    }
    Ok(())
}

/// The day of the reports that are made here, not long ago.
static DAY: LazyLock<String> = LazyLock::new(|| {
    let day = Utc::now() - TimeDelta::days(2);
    day.format("%Y-%m-%d").to_string()
});

/// A report of the hour that begins at `hour` o'clock: a container that cost 1.5, and what its
/// node had left, 0.5.
fn report_of(cluster: &str, shipment: &str, hour: u32) -> Value {
    let day = DAY.as_str();
    let begins = format!("{day}T{hour:02}:00:00Z");
    let ends = format!("{day}T{:02}:00:00Z", hour + 1);
    json!({
        "clusterName": cluster,
        "currency": "USD",
        "shipmentId": shipment,
        "shipmentChunk": 0,
        "allocations": [
            { "windowStart": begins, "windowEnd": ends, "namespace": "shop", "podName": "web-0", "containerName": "web", "cpuCost": 1.0, "ramCost": 0.5, "totalCost": 1.5 },
            { "windowStart": begins, "windowEnd": ends, "namespace": "__idle__", "totalCost": 0.5 },
        ],
    })
}

/// The costs of an hour of years ago, or of a day to come, are left out, and those beside them
/// stored: each such day would be one of its own in the table.
#[tokio::test]
async fn costs_of_more_than_a_year_ago_or_of_a_day_to_come_are_left_out() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&[COSTS]).await?);
    clickhouse
        .execute(&format!("SYSTEM STOP TTL MERGES {COSTS}Local"))
        .await?;
    let project = Uuid::new_v4();
    add_project(&pool, project).await?;
    let table = KubernetesCostTable::new(&clickhouse, Semaphore::from_backend(None));
    let server = Server::over(&pool, project, table)?;
    let mut report = report_of("prod-eu", "s-one", 3);
    let allocations = report["allocations"].as_array_mut().ok_or("no costs")?;
    for days_ago in [20_000, 401, -2] {
        let begins = Utc::now() - TimeDelta::days(days_ago);
        let mut other = allocations[0].clone();
        other["windowStart"] = json!(begins.to_rfc3339());
        other["windowEnd"] = json!((begins + TimeDelta::hours(1)).to_rfc3339());
        allocations.push(other);
    }
    let (logged, _guard) = Logged::start();
    assert_eq!(server.send(&report).await?, (StatusCode::OK, None));
    let said = logged.with("Kubernetes costs that are not of the last 400 days");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("left_out=3"), "{said:?}");
    let days: Vec<String> = stored(&clickhouse)
        .await?
        .iter()
        .filter_map(|row| row["windowStart"].as_str()?.get(..10).map(str::to_string))
        .collect();
    assert_eq!(days, [DAY.as_str(), DAY.as_str()]);
    let metrics = server.metrics();
    assert!(!metrics.is_empty());
    for metric in metrics {
        let time = metric["time"].as_str().unwrap_or_default();
        assert!(time.starts_with(DAY.as_str()), "{metric}");
    }
    Ok(())
}

/// Two replicas of an agent send each hour at the same time, each to another server.
#[tokio::test]
async fn an_hour_two_servers_take_in_at_once_is_stored_once() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&[COSTS]).await?);
    let valkey = or_skip!(ou_testkit::service_url("OU_TEST_VALKEY_URL")?);
    clickhouse
        .execute(&format!("SYSTEM STOP TTL MERGES {COSTS}Local"))
        .await?;
    let project = Uuid::new_v4();
    add_project(&pool, project).await?;
    add_cluster(&pool, project, Uuid::new_v4(), "prod-eu").await?;
    let mut servers = Vec::new();
    for _ in 0..2 {
        let valkey = ValkeyCacheBackend::connect(&valkey).await?;
        let locks = Semaphore::from_backend(Some(&valkey));
        let table = KubernetesCostTable::new(&clickhouse, locks);
        servers.push(Server::over(&pool, project, table)?);
    }
    let [one, other] = servers.as_slice() else {
        return Err("two servers".into());
    };

    let mut total = 0.0;
    for hour in 0..5 {
        let (from_one, from_other) = (
            report_of("prod-eu", "s-one", hour),
            report_of("prod-eu", "s-other", hour),
        );
        let answers = tokio::join!(one.send(&from_one), other.send(&from_other));
        for answer in [answers.0?, answers.1?] {
            assert_eq!(answer, (StatusCode::OK, None), "{hour} o'clock");
        }
        let rows = stored(&clickhouse).await?;
        assert_eq!(rows.len(), 2 * (hour as usize + 1), "{hour} o'clock");
        for metric in one.metrics().iter().chain(&other.metrics()) {
            if metric["name"] == "oneuptime.kubernetes.cost.total" {
                total += metric["value"].as_f64().unwrap_or(f64::NAN);
            }
        }
    }
    assert_eq!(total, 5.0 * 2.0, "what the five hours cost");
    Ok(())
}

/// The first report of a cluster makes it, connected and seen, under the name it says; its rows
/// and its metrics have the key a metric of it has, however either writes the name.
#[tokio::test]
async fn a_cluster_is_known_by_its_costs_as_by_its_other_telemetry() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&[COSTS]).await?);
    clickhouse
        .execute(&format!("SYSTEM STOP TTL MERGES {COSTS}Local"))
        .await?;
    let project = Uuid::new_v4();
    add_project(&pool, project).await?;
    let table = KubernetesCostTable::new(&clickhouse, Semaphore::from_backend(None));
    let server = Server::over(&pool, project, table)?;

    // The second name is the first in another case; the third is longer than the cluster's column.
    let long = "n".repeat(120);
    for (hour, name) in ["Prod-EU | 1", "prod-eu | 1", long.as_str()]
        .into_iter()
        .enumerate()
    {
        let report = report_of(name, &format!("s{hour}"), u32::try_from(hour)?);
        assert_eq!(server.send(&report).await?, (StatusCode::OK, None));
    }
    let clusters: Vec<(Uuid, String, Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "_id", "clusterIdentifier", "otelCollectorStatus",
                  COALESCE("lastSeenAt" > now() - interval '1 minute', false)
           FROM "KubernetesCluster" WHERE "projectId" = $1 ORDER BY "clusterIdentifier" DESC"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let [prod, cut] = clusters.as_slice() else {
        return Err(format!("two clusters: {clusters:?}").into());
    };
    assert_eq!(
        (prod.1.as_str(), cut.1.as_str()),
        ("Prod-EU | 1", &long[..100])
    );
    for (_, name, status, is_seen) in &clusters {
        assert_eq!(
            (status.as_deref(), *is_seen),
            (Some("connected"), true),
            "{name}"
        );
    }

    let sent = json!({ "resourceMetrics": [{
        "resource": { "attributes": [
            { "key": "k8s.cluster.name", "value": { "stringValue": "prod-EU | 1" } }
        ] },
        "scopeMetrics": [{ "metrics": [
            { "name": "k8s.node.uptime", "gauge": { "dataPoints": [{ "asInt": "5" }] } }
        ] }],
    }] });
    let metric = materialize_otlp_metrics_to_json(
        &project.to_string(),
        &decode_metrics_json(sent.to_string().as_bytes())?,
        None,
        None,
        chrono::Utc::now(),
    );
    let key = metric
        .first()
        .and_then(|metric| metric["k8sClusterEntityKey"].as_str())
        .filter(|key| !key.is_empty())
        .ok_or("a metric without the key of its cluster")?;
    let of_prod = |rows: Vec<Value>, column: &str| -> Vec<Value> {
        let id = json!(prod.0.to_string());
        rows.into_iter().filter(|row| row[column] == id).collect()
    };
    let rows = of_prod(stored(&clickhouse).await?, "kubernetesClusterId");
    let points = of_prod(server.metrics(), "primaryEntityId");
    assert_eq!((rows.len(), points.is_empty()), (4, false));
    for row in rows.iter().chain(&points) {
        assert_eq!(row["k8sClusterEntityKey"], json!(key), "{row}");
    }
    Ok(())
}

/// While ClickHouse does not answer, or nobody can say for how long the project keeps its costs
/// (#18869), an agent is told to send its report again, and nothing says that the hour cost
/// something: sent again, the hour is there with its metrics.
#[tokio::test]
async fn a_report_that_could_not_be_stored_is_asked_for_again() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&[COSTS]).await?);
    clickhouse
        .execute(&format!("SYSTEM STOP TTL MERGES {COSTS}Local"))
        .await?;
    let project = Uuid::new_v4();
    add_project(&pool, project).await?;
    let away = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let report = report_of("prod-eu", "s1", 10);

    let locks = || Semaphore::from_backend(None);
    let server = Server::over(&pool, project, KubernetesCostTable::new(&away, locks()))?;
    assert_eq!(
        server.send(&report).await?,
        (StatusCode::SERVICE_UNAVAILABLE, Some("5".to_string()))
    );
    assert_eq!((server.metrics(), server.catalog()), (vec![], vec![]));

    let server = Server::over(
        &pool,
        project,
        KubernetesCostTable::new(&clickhouse, locks()),
    )?;
    let projects = &server.pipeline.projects;
    projects.set_unreadable(project.to_string(), true);
    assert_eq!(
        server.send(&report).await?,
        (StatusCode::SERVICE_UNAVAILABLE, Some("5".to_string()))
    );
    assert!(stored(&clickhouse).await?.is_empty());
    projects.set_unreadable(project.to_string(), false);
    assert_eq!(server.send(&report).await?, (StatusCode::OK, None));
    assert_eq!(stored(&clickhouse).await?.len(), 2);
    assert_eq!((server.metrics().len(), server.catalog().len()), (4, 4));
    Ok(())
}
