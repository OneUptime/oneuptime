//! The Docker, Podman and Docker Swarm inventories written from telemetry (#14502),
//! on a live PostgreSQL and a server without Valkey: what the agents send, driven through
//! the ingest, lands in `DockerResource`, `PodmanResource` and `DockerSwarmResource` as Node
//! wrote it, and a Swarm cluster's row says how much it holds.
//!
//! The docker_stats readings are Node's `DockerStatsCapture` fixture (a real scrape
//! of five postgres:16 containers); the Swarm snapshot is the swarm agent's
//! `inventory-snapshot.sh` records as its collector sends them (an OTLP map body).

use chrono::{DateTime, TimeDelta, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    AuthorizedIngest, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::inventory::snapshot_throttle;
use ou_telemetry::otlp_codec::{decode_logs_json, decode_metrics_json};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tempfile::{tempdir, TempDir};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A swarm row as the test reads it back: kind, external id, name, readiness,
/// replicas and state.
type SwarmRow = (
    String,
    String,
    Option<String>,
    Option<bool>,
    Option<i32>,
    Option<String>,
);

/// `CAPTURE_TIME_UNIX_NANO`: 2026-09-25T01:10:20.523Z, one scrape for all five.
const CAPTURE_TIME_UNIX_NANO: &str = "1790298620523629320";
const CAPTURE_OBSERVED_AT: &str = "2026-09-25T01:10:20.523+00:00";

struct Captured {
    name: &'static str,
    id: &'static str,
    labels: &'static [(&'static str, &'static str)],
    cpu: f64,
    memory: &'static str,
    uptime_seconds: f64,
}

/// `CAPTURED_CONTAINERS`.
const CAPTURED: [Captured; 5] = [
    Captured {
        name: "e2e-docker-spans-compose-postgres-2",
        id: "bf32d18b5a0a30e96bac6b726df561963840e3329174b387d1b822ae6796ea35",
        labels: &[
            ("com.docker.compose.service", "postgres"),
            ("com.docker.compose.oneoff", "False"),
            ("com.docker.compose.project", "e2e-docker-spans-compose"),
        ],
        cpu: 0.005351656502145266,
        memory: "24342528",
        uptime_seconds: 6221.595296978,
    },
    Captured {
        name: "e2e-docker-spans-tc-pg",
        id: "f7c01bbfb85421e308df235a74bca2d206559b3e093ef85eff8216d11f6c61d8",
        labels: &[
            (
                "org.testcontainers.sessionId",
                "5c1f0a54-e2e0-4d7b-9f35-2c9b7cbb0e11",
            ),
            ("org.testcontainers", "true"),
        ],
        cpu: 0.003536756958639884,
        memory: "24109056",
        uptime_seconds: 6220.72516492,
    },
    Captured {
        name: "e2e-docker-spans-compose-oneoff",
        id: "20c2a26f4fb4c7fac70b652a47c11fc0123ac36fd03330890f162379bfa9cc3d",
        labels: &[
            ("com.docker.compose.service", "postgres"),
            ("com.docker.compose.oneoff", "True"),
            ("com.docker.compose.project", "e2e-docker-spans-compose"),
        ],
        cpu: 0.0035405866303041453,
        memory: "24068096",
        uptime_seconds: 6220.315137091,
    },
    Captured {
        name: "e2e-docker-spans-compose-postgres-1",
        id: "1b09d4df414d90f1c3afc18ed6076e56d0f27e8b18cca4c18e1776ae7e8ad107",
        labels: &[
            ("com.docker.compose.service", "postgres"),
            ("com.docker.compose.oneoff", "False"),
            ("com.docker.compose.project", "e2e-docker-spans-compose"),
        ],
        cpu: 0.005343887131549871,
        memory: "24289280",
        uptime_seconds: 6221.466024677,
    },
    Captured {
        name: "e2e-docker-spans-pg-2",
        id: "dde8ff1adfdc086759c7b2484e59e46eb4cd33461843b6cc8c0ddb26adde4254",
        labels: &[],
        cpu: 0.0036074331947088104,
        memory: "24113152",
        uptime_seconds: 6221.217630502,
    },
];

fn string_attributes(values: &[(String, String)]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
            .collect(),
    )
}

/// `capturedResourceMetrics`: one container's block as docker_stats emits it.
fn captured_resource_metrics(container: &Captured, runtime: &str, time: &str) -> Value {
    let mut attributes = vec![
        ("container.runtime".to_string(), runtime.to_string()),
        (
            "container.hostname".to_string(),
            container.id[..12].to_string(),
        ),
        ("container.id".to_string(), container.id.to_string()),
        (
            "container.image.name".to_string(),
            "postgres:16".to_string(),
        ),
        ("container.name".to_string(), container.name.to_string()),
    ];
    for (key, value) in container.labels {
        attributes.push((format!("container.label.{key}"), (*value).to_string()));
    }
    attributes.push(("host.name".to_string(), "probe-host".to_string()));
    attributes.push(("oneuptime.agent.version".to_string(), "probe".to_string()));
    let point = |value: Value| {
        let mut point = json!({ "startTimeUnixNano": "1790298619425530943", "timeUnixNano": time });
        if let (Some(point), Some(value)) = (point.as_object_mut(), value.as_object()) {
            point.extend(value.clone());
        }
        point
    };
    json!({
        "resource": { "attributes": string_attributes(&attributes) },
        "scopeMetrics": [{
            "scope": {
                "name": "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/dockerstatsreceiver",
                "version": "0.161.0"
            },
            "metrics": [
                { "name": "container.cpu.utilization", "unit": "1",
                  "gauge": { "dataPoints": [point(json!({ "asDouble": container.cpu }))] } },
                { "name": "container.memory.usage.total", "unit": "By",
                  "sum": { "dataPoints": [point(json!({ "asInt": container.memory }))], "aggregationTemporality": 2 } },
                { "name": "container.restarts", "unit": "{restarts}",
                  "sum": { "dataPoints": [point(json!({ "asInt": "0" }))], "aggregationTemporality": 2, "isMonotonic": true } },
                { "name": "container.uptime", "unit": "s",
                  "gauge": { "dataPoints": [point(json!({ "asDouble": container.uptime_seconds }))] } }
            ]
        }]
    })
}

/// `capturedStartedAt`: the scrape time less the uptime, to the millisecond.
fn captured_started_at(container: &Captured) -> DateTime<Utc> {
    let observed_ms = 1_790_298_620_523_f64;
    DateTime::<Utc>::from_timestamp_millis(
        (observed_ms - container.uptime_seconds * 1000.0).round() as i64,
    )
    .unwrap_or_default()
}

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _wal: TempDir,
    pool: PgPool,
    service: OtlpIngestService,
    auth: AuthorizedIngest,
    project_id: String,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Inventories', $1, 1)"#,
    )
    .bind(&project_id)
    .execute(&pool)
    .await?;
    let wal = tempdir()?;
    let resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool.clone())),
        Arc::new(LocalCacheBackend::new(4096)),
    ));
    let wal_writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(wal.path()),
    ))?);
    let service = OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer,
        encryption_secret: "inventory-test-secret".to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: resolver,
    };
    let auth = AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    };
    Ok(Some(Harness {
        _db: db,
        _wal: wal,
        pool,
        service,
        auth,
        project_id,
    }))
}

impl Harness {
    async fn metrics(&self, resource_metrics: Vec<Value>) -> TestResult {
        let body = json!({ "resourceMetrics": resource_metrics }).to_string();
        let request = decode_metrics_json(body.as_bytes())?;
        self.service
            .ingest_typed_metrics(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    async fn logs(&self, resource: Value, records: Vec<Value>) -> TestResult {
        let body = json!({ "resourceLogs": [{
            "resource": { "attributes": resource },
            "scopeLogs": [{ "logRecords": records }]
        }] })
        .to_string();
        let request = decode_logs_json(body.as_bytes())?;
        self.service
            .ingest_typed_logs(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    /// What the agent of the swarm `name` sends.
    async fn swarm_logs(&self, name: &str, records: &[Value]) -> TestResult {
        let resource = string_attributes(&[
            ("docker.swarm.cluster.name".to_string(), name.to_string()),
            ("oneuptime.agent.version".to_string(), "9.9.9".to_string()),
        ]);
        self.logs(resource, records.to_vec()).await
    }

    /// How much the row of the swarm `name` says that it holds: nodes, ready ones, managers,
    /// services, tasks, running ones, stacks and networks.
    async fn swarm_counts(&self, name: &str) -> Result<Vec<i32>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT ARRAY["nodeCount", "readyNodeCount", "managerNodeCount", "serviceCount",
                            "taskCount", "runningTaskCount", "stackCount", "networkCount"]
                 FROM "DockerSwarmCluster" WHERE "projectId" = $1::uuid AND "name" = $2"#,
        )
        .bind(&self.project_id)
        .bind(name)
        .fetch_one(&self.pool)
        .await
    }

    async fn host_id(&self, table: &str) -> Result<String, Box<dyn std::error::Error>> {
        let sql = format!(r#"SELECT "_id"::text FROM "{table}" WHERE "projectId" = $1::uuid"#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(&self.project_id)
            .fetch_one(&self.pool)
            .await?)
    }
}

async fn container_rows(
    pool: &PgPool,
    table: &str,
    host_column: &str,
    host_id: &str,
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "kind", "name", "containerId", "imageName", "state", "labels",
                  "latestCpuPercent"::float8 AS "cpu", "latestMemoryBytes", "metricsUpdatedAt",
                  "lastSeenAt", "resourceCreationTimestamp"
           FROM "{table}" WHERE "{host_column}" = $1::uuid ORDER BY "name""#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(host_id)
        .fetch_all(pool)
        .await
}

fn rfc3339(at: Option<DateTime<Utc>>) -> Option<String> {
    at.map(|at| at.to_rfc3339())
}

async fn assert_captured_rows(
    h: &Harness,
    runtime: &str,
    table: &str,
    host_table: &str,
    host_column: &str,
) -> TestResult {
    h.metrics(
        CAPTURED
            .iter()
            .map(|c| captured_resource_metrics(c, runtime, CAPTURE_TIME_UNIX_NANO))
            .collect(),
    )
    .await?;
    let host_id = h.host_id(host_table).await?;
    let rows = container_rows(&h.pool, table, host_column, &host_id).await?;
    assert_eq!(rows.len(), 5, "one row per container");
    for container in &CAPTURED {
        let Some(row) = rows
            .iter()
            .find(|row| row.try_get::<String, _>("name").ok().as_deref() == Some(container.name))
        else {
            return Err(format!("no row for {}", container.name).into());
        };
        assert_eq!(row.try_get::<String, _>("kind")?, "Container");
        assert_eq!(
            row.try_get::<Option<String>, _>("containerId")?.as_deref(),
            Some(container.id)
        );
        assert_eq!(
            row.try_get::<Option<String>, _>("imageName")?.as_deref(),
            Some("postgres:16")
        );
        assert_eq!(
            row.try_get::<Option<String>, _>("state")?.as_deref(),
            Some("running")
        );
        let labels: Option<Value> = row.try_get("labels")?;
        let expected: Option<Value> = (!container.labels.is_empty()).then(|| {
            Value::Object(
                container
                    .labels
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), Value::String((*v).to_string())))
                    .collect(),
            )
        });
        assert_eq!(labels, expected, "{}'s labels", container.name);
        let cpu: Option<f64> = row.try_get("cpu")?;
        assert!(
            cpu.is_some_and(|cpu| (cpu - container.cpu).abs() < 1e-12),
            "docker_stats sends the CPU in percent under the fraction unit: {cpu:?}"
        );
        assert_eq!(
            row.try_get::<Option<i64>, _>("latestMemoryBytes")?,
            container.memory.parse::<i64>().ok()
        );
        assert_eq!(
            rfc3339(row.try_get("metricsUpdatedAt")?).as_deref(),
            Some(CAPTURE_OBSERVED_AT)
        );
        assert_eq!(
            rfc3339(row.try_get("lastSeenAt")?).as_deref(),
            Some(CAPTURE_OBSERVED_AT)
        );
        assert_eq!(
            row.try_get::<Option<DateTime<Utc>>, _>("resourceCreationTimestamp")?,
            Some(captured_started_at(container)),
            "{}'s start is the scrape time less its uptime",
            container.name
        );
    }
    Ok(())
}

#[tokio::test]
async fn docker_stats_readings_list_each_container_with_its_labels_start_and_readings() -> TestResult
{
    let h = ou_testkit::or_skip!(harness().await?);
    assert_captured_rows(&h, "docker", "DockerResource", "DockerHost", "dockerHostId").await?;
    // The host is Node's: `container.runtime` docker, named by its `host.name`.
    let name: String = sqlx::query_scalar(r#"SELECT "hostIdentifier" FROM "DockerHost""#)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(name, "probe-host");
    Ok(())
}

#[tokio::test]
async fn podman_readings_list_each_container_on_its_podman_host() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    assert_captured_rows(&h, "podman", "PodmanResource", "PodmanHost", "podmanHostId").await?;
    let docker_rows: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DockerResource""#)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(
        docker_rows, 0,
        "a Podman host's containers are not a Docker host's"
    );
    Ok(())
}

#[tokio::test]
async fn an_older_reading_never_regresses_a_newer_row_and_long_values_are_clamped() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let container = &CAPTURED[0];
    h.metrics(vec![captured_resource_metrics(
        container,
        "docker",
        CAPTURE_TIME_UNIX_NANO,
    )])
    .await?;
    // A reading a minute older, with other values: the newer row stays.
    let older = Captured {
        cpu: 0.9,
        memory: "1",
        ..Captured { ..CAPTURED[0] }
    };
    h.metrics(vec![captured_resource_metrics(
        &older,
        "docker",
        "1790298560523629320",
    )])
    .await?;
    let host_id = h.host_id("DockerHost").await?;
    let rows = container_rows(&h.pool, "DockerResource", "dockerHostId", &host_id).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rfc3339(rows[0].try_get("lastSeenAt")?).as_deref(),
        Some(CAPTURE_OBSERVED_AT)
    );
    assert_eq!(
        rows[0].try_get::<Option<i64>, _>("latestMemoryBytes")?,
        container.memory.parse::<i64>().ok()
    );

    // A name past the column's 500 characters and an id past its 100 are clamped.
    let long_name: &'static str = Box::leak("n".repeat(600).into_boxed_str());
    let long_id: &'static str = Box::leak("a".repeat(150).into_boxed_str());
    let long = Captured {
        name: long_name,
        id: long_id,
        ..Captured { ..CAPTURED[1] }
    };
    let mut block = captured_resource_metrics(&long, "docker", CAPTURE_TIME_UNIX_NANO);
    // `container.hostname` is the id's first 12 characters, as the receiver sends it.
    if let Some(attributes) = block.pointer_mut("/resource/attributes/1/value") {
        *attributes = json!({ "stringValue": "aaaaaaaaaaaa" });
    }
    h.metrics(vec![block]).await?;
    let (name, id): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "name", "containerId" FROM "DockerResource" WHERE length("name") = 500"#,
    )
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(name, "n".repeat(500));
    assert_eq!(id, Some("a".repeat(100)));
    Ok(())
}

#[tokio::test]
async fn the_snapshot_throttle_writes_an_unchanged_container_once_a_window() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    snapshot_throttle::configure(60_000, None);
    let container = &CAPTURED[3];
    h.metrics(vec![captured_resource_metrics(
        container,
        "docker",
        CAPTURE_TIME_UNIX_NANO,
    )])
    .await?;
    // A minute later, the same container (same id, image, labels and start): left
    // unwritten for the window, as Node's IngestSnapshotThrottle left it.
    let later = Captured {
        memory: "99",
        uptime_seconds: container.uptime_seconds + 60.0,
        ..Captured { ..CAPTURED[3] }
    };
    h.metrics(vec![captured_resource_metrics(
        &later,
        "docker",
        "1790298680523629320",
    )])
    .await?;
    let host_id = h.host_id("DockerHost").await?;
    let rows = container_rows(&h.pool, "DockerResource", "dockerHostId", &host_id).await?;
    assert_eq!(
        rows[0].try_get::<Option<i64>, _>("latestMemoryBytes")?,
        Some(24_289_280)
    );
    // Another run of the container (a new id): written at once.
    let restarted = Captured {
        id: "2222222222222222222222222222222222222222222222222222222222222222",
        memory: "77",
        ..Captured { ..CAPTURED[3] }
    };
    h.metrics(vec![captured_resource_metrics(
        &restarted,
        "docker",
        "1790298690523629320",
    )])
    .await?;
    let rows = container_rows(&h.pool, "DockerResource", "dockerHostId", &host_id).await?;
    assert_eq!(
        rows[0].try_get::<Option<i64>, _>("latestMemoryBytes")?,
        Some(77)
    );
    assert_eq!(
        rows[0]
            .try_get::<Option<String>, _>("containerId")?
            .as_deref(),
        Some(restarted.id)
    );
    snapshot_throttle::configure(0, None);
    Ok(())
}

fn docker_log(kind: &str, data: Value, time_unix_nano: &str) -> Value {
    json!({
        "timeUnixNano": time_unix_nano,
        "body": { "stringValue": json!({ "data": data }).to_string() },
        "attributes": [{ "key": "oneuptime.docker.kind", "value": { "stringValue": kind } }]
    })
}

#[tokio::test]
async fn a_docker_snapshot_lists_containers_images_networks_and_volumes() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let resource = string_attributes(&[
        ("container.runtime".to_string(), "docker".to_string()),
        ("host.name".to_string(), "snap-host".to_string()),
    ]);
    let now = Utc::now();
    let t1 = (now.timestamp_nanos_opt().unwrap_or_default() - 60_000_000_000).to_string();
    let t2 = now.timestamp_nanos_opt().unwrap_or_default().to_string();
    h.logs(
        resource.clone(),
        vec![
            docker_log(
                "Container",
                json!({ "Names": "/web", "Id": "abcdef1234567890", "Image": "nginx:1.25", "State": "Running",
                        "Labels": { "tier": "front" }, "CreatedAt": "2024-01-15 10:30:00 +0000 UTC" }),
                &t2,
            ),
            docker_log("Image", json!({ "Repository": "nginx", "Tag": "1.25", "ID": "sha256:0123456789abcdef" }), &t2),
            docker_log("Network", json!({ "Name": "bridge", "ID": "fedcba9876543210", "Driver": "bridge", "Scope": "local" }), &t2),
            docker_log("Volume", json!({ "Name": "pgdata", "Driver": "local" }), &t2),
            docker_log("Service", json!({ "Name": "not-a-docker-kind" }), &t2),
        ],
    )
    .await?;
    let host_id = h.host_id("DockerHost").await?;
    let rows = container_rows(&h.pool, "DockerResource", "dockerHostId", &host_id).await?;
    let summary: Vec<(String, String, Option<String>, Option<String>)> = rows
        .iter()
        .map(|row| {
            Ok::<_, sqlx::Error>((
                row.try_get("kind")?,
                row.try_get("name")?,
                row.try_get("containerId")?,
                row.try_get("state")?,
            ))
        })
        .collect::<Result<_, _>>()?;
    assert_eq!(
        summary,
        vec![
            (
                "Network".into(),
                "bridge".into(),
                Some("fedcba987654".into()),
                Some("bridge/local".into())
            ),
            (
                "Image".into(),
                "nginx:1.25".into(),
                Some("0123456789ab".into()),
                None
            ),
            ("Volume".into(), "pgdata".into(), None, Some("local".into())),
            (
                "Container".into(),
                "web".into(),
                Some("abcdef123456".into()),
                Some("running".into())
            ),
        ]
    );
    let web = rows
        .iter()
        .find(|row| row.try_get::<String, _>("name").ok().as_deref() == Some("web"));
    assert_eq!(
        web.map(|row| row.try_get::<Option<Value>, _>("labels"))
            .transpose()?
            .flatten(),
        Some(json!({ "tier": "front" }))
    );
    assert_eq!(
        web.map(|row| row.try_get("resourceCreationTimestamp"))
            .transpose()?
            .and_then(rfc3339)
            .as_deref(),
        Some("2024-01-15T10:30:00+00:00")
    );

    // An older snapshot never takes a newer row back; a newer one keeps what it
    // leaves out.
    h.logs(
        resource.clone(),
        vec![docker_log(
            "Container",
            json!({ "Names": "/web", "State": "exited" }),
            &t1,
        )],
    )
    .await?;
    let state: Option<String> =
        sqlx::query_scalar(r#"SELECT "state" FROM "DockerResource" WHERE "name" = 'web'"#)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(state.as_deref(), Some("running"));
    let t3 = (now.timestamp_nanos_opt().unwrap_or_default() + 1_000_000_000).to_string();
    h.logs(
        resource,
        vec![docker_log(
            "Container",
            json!({ "Names": "/web", "State": "Paused" }),
            &t3,
        )],
    )
    .await?;
    let (state, id): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "state", "containerId" FROM "DockerResource" WHERE "name" = 'web'"#,
    )
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(state.as_deref(), Some("paused"));
    assert_eq!(
        id.as_deref(),
        Some("abcdef123456"),
        "an id the snapshot leaves out is kept"
    );
    Ok(())
}

fn kv(key: &str, value: Value) -> Value {
    json!({ "key": key, "value": value })
}

fn text(value: &str) -> Value {
    json!({ "stringValue": value })
}

/// A record of the swarm agent's snapshot as its collector sends it: the kind as an
/// attribute, the object as an OTLP map body (`move attributes.data -> body`).
fn swarm_log(kind: &str, fields: Vec<(&str, Value)>) -> Value {
    json!({
        "observedTimeUnixNano": "1700000000000000000",
        "body": { "kvlistValue": { "values": fields.into_iter().map(|(k, v)| kv(k, v)).collect::<Vec<_>>() } },
        "attributes": [kv("oneuptime.dockerswarm.kind", text(kind))]
    })
}

#[tokio::test]
async fn a_swarm_snapshot_lists_the_cluster_and_counts_it() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.swarm_logs(
        "shop",
        &[
            swarm_log(
                "Node",
                vec![
                    ("ID", text("n1")),
                    ("Hostname", text("mgr-1")),
                    ("Status", text("Ready")),
                    ("ManagerStatus", text("Leader")),
                    ("NanoCPUs", text("4000000000")),
                ],
            ),
            swarm_log(
                "Node",
                vec![
                    ("ID", text("n2")),
                    ("Hostname", text("worker-1")),
                    ("Status", text("Down")),
                    ("ManagerStatus", text("")),
                ],
            ),
            swarm_log(
                "Service",
                vec![
                    ("ID", text("s1")),
                    ("Name", text("shop_api")),
                    ("Mode", text("replicated")),
                    ("Replicas", text("2/3")),
                    ("Image", text("shop/api:1")),
                ],
            ),
            swarm_log(
                "Task",
                vec![
                    ("ID", text("t1")),
                    ("Name", text("shop_api.1")),
                    ("CurrentState", text("Running 5 minutes ago")),
                    ("Node", text("mgr-1")),
                ],
            ),
            swarm_log(
                "Task",
                vec![
                    ("ID", text("t2")),
                    ("Name", text("shop_api.2")),
                    ("CurrentState", text("Failed 1 minute ago")),
                ],
            ),
            swarm_log(
                "Stack",
                vec![("Name", text("shop")), ("Services", text("1"))],
            ),
            swarm_log(
                "Network",
                vec![
                    ("ID", text("net1")),
                    ("Name", text("shop_default")),
                    ("Driver", text("overlay")),
                    ("Scope", text("swarm")),
                ],
            ),
            swarm_log(
                "Volume",
                vec![
                    ("Name", text("pgdata")),
                    ("Node", text("mgr-1")),
                    ("SizeBytes", json!({ "doubleValue": 2048.0 })),
                ],
            ),
            swarm_log("Snapshot", vec![("TakenAt", text("2026-12-16T00:00:00Z"))]),
        ],
    )
    .await?;
    let cluster_id = h.host_id("DockerSwarmCluster").await?;
    let rows: Vec<SwarmRow> = sqlx::query_as(
        r#"SELECT "kind", "externalId", "state", "isReady", "runningReplicas", "stackName"
           FROM "DockerSwarmResource" WHERE "dockerSwarmClusterId" = $1::uuid ORDER BY "kind", "externalId""#,
    )
    .bind(&cluster_id)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(
        rows,
        vec![
            (
                "Network".into(),
                "network/net1".into(),
                Some("swarm".into()),
                None,
                None,
                None
            ),
            (
                "Node".into(),
                "node/n1".into(),
                Some("Ready".into()),
                Some(true),
                None,
                None
            ),
            (
                "Node".into(),
                "node/n2".into(),
                Some("Down".into()),
                Some(false),
                None,
                None
            ),
            (
                "Service".into(),
                "service/s1".into(),
                Some("2/3".into()),
                Some(false),
                Some(2),
                Some("shop".into())
            ),
            (
                "Stack".into(),
                "stack/shop".into(),
                Some("1 services".into()),
                None,
                None,
                Some("shop".into())
            ),
            (
                "Task".into(),
                "task/t1".into(),
                Some("running".into()),
                Some(true),
                None,
                Some("shop".into())
            ),
            (
                "Task".into(),
                "task/t2".into(),
                Some("failed".into()),
                Some(false),
                None,
                Some("shop".into())
            ),
            (
                "Volume".into(),
                "volume/pgdata@mgr-1".into(),
                None,
                None,
                None,
                None
            ),
        ]
    );
    let attributes: Option<Value> = sqlx::query_scalar(
        r#"SELECT "attributes" FROM "DockerSwarmResource" WHERE "externalId" = 'node/n1'"#,
    )
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        attributes.as_ref().map(|a| a["cpus"].clone()),
        Some(json!(4))
    );
    assert_eq!(
        attributes.as_ref().map(|a| a["isLeader"].clone()),
        Some(json!(true))
    );

    assert_eq!(h.swarm_counts("shop").await?, [2, 1, 1, 1, 2, 1, 1, 1]);

    // The tasks' containers' readings land on their rows (`<service>.<slot>.<task id>`).
    let task_metrics = json!({
        "resource": { "attributes": string_attributes(&[
            ("docker.swarm.cluster.name".to_string(), "shop".to_string()),
            ("container.name".to_string(), "shop_api.1.t1".to_string()),
        ]) },
        "scopeMetrics": [{
            "scope": { "name": "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/dockerstatsreceiver" },
            "metrics": [
                { "name": "container.cpu.utilization", "unit": "1",
                  "gauge": { "dataPoints": [{ "timeUnixNano": "1790298620523629320", "asDouble": 12.5 }] } },
                { "name": "container.memory.usage.total", "unit": "By",
                  "sum": { "dataPoints": [{ "timeUnixNano": "1790298620523629320", "asInt": "1048576" }] } },
                { "name": "container.memory.percent", "unit": "1",
                  "gauge": { "dataPoints": [{ "timeUnixNano": "1790298620523629320", "asDouble": 3.25 }] } }
            ]
        }]
    });
    h.metrics(vec![task_metrics]).await?;
    let (cpu, memory, memory_percent): (Option<f64>, Option<i64>, Option<f64>) = sqlx::query_as(
        r#"SELECT "latestCpuPercent"::float8, "latestMemoryBytes", "latestMemoryPercent"::float8
           FROM "DockerSwarmResource" WHERE "externalId" = 'task/t1'"#,
    )
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        (cpu, memory, memory_percent),
        (Some(12.5), Some(1_048_576), Some(3.25))
    );
    Ok(())
}

fn swarm_node(id: &str, status: &str, manager: &str) -> Value {
    swarm_log(
        "Node",
        vec![
            ("ID", text(id)),
            ("Hostname", text(id)),
            ("Status", text(status)),
            ("ManagerStatus", text(manager)),
        ],
    )
}

fn swarm_service(name: &str) -> Value {
    swarm_log(
        "Service",
        vec![
            ("ID", text(name)),
            ("Name", text(name)),
            ("Replicas", text("1/1")),
        ],
    )
}

fn swarm_task(id: &str, state: &str) -> Value {
    swarm_log(
        "Task",
        vec![
            ("ID", text(id)),
            ("Name", text("shop_api.1")),
            ("CurrentState", text(state)),
        ],
    )
}

/// A record of a snapshot that was taken at a time of its own.
fn taken_at(at: DateTime<Utc>, mut record: Value) -> Value {
    record["timeUnixNano"] = json!(format!("{}000000", at.timestamp_millis()));
    record
}

/// The agent of a large swarm sends its snapshot in several requests, and each names some of the
/// services and tasks.
#[tokio::test]
async fn a_swarm_whose_snapshot_comes_in_several_requests_is_counted_whole_in_any_order(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let parts = [
        vec![
            swarm_node("mgr-1", "Ready", "Leader"),
            swarm_node("worker-1", "Down", ""),
            swarm_service("shop_api"),
            swarm_service("shop_web"),
        ],
        vec![
            swarm_service("shop_db"),
            swarm_log(
                "Stack",
                vec![("Name", text("shop")), ("Services", text("3"))],
            ),
            swarm_task("t1", "Running 5 minutes ago"),
            swarm_task("t2", "Running 5 minutes ago"),
        ],
        vec![
            swarm_task("t3", "Failed 1 minute ago"),
            swarm_log(
                "Network",
                vec![("ID", text("net1")), ("Name", text("shop_default"))],
            ),
        ],
    ];
    for (swarm, order) in [
        ("first-to-last", [0, 1, 2]),
        ("last-to-first", [2, 1, 0]),
        ("from-the-middle", [1, 0, 2]),
    ] {
        for part in order {
            h.swarm_logs(swarm, &parts[part]).await?;
        }
        let counts = h.swarm_counts(swarm).await?;
        assert_eq!(counts, [2, 1, 1, 3, 3, 2, 1, 1], "{swarm}");

        // What names only the nodes says nothing of the rest.
        h.swarm_logs(swarm, &[swarm_node("worker-1", "Ready", "")])
            .await?;
        let counts = h.swarm_counts(swarm).await?;
        assert_eq!(counts, [2, 2, 1, 3, 3, 2, 1, 1], "{swarm}");
    }
    Ok(())
}

/// The row of a task that was replaced stays until the sweep takes it. The swarm's pages leave it
/// out as soon as a newer snapshot lists the tasks without it, and so do its numbers.
#[tokio::test]
async fn a_task_that_was_replaced_is_counted_no_more() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let before = Utc::now() - TimeDelta::minutes(5);
    h.swarm_logs(
        "shop",
        &[
            taken_at(before, swarm_service("shop_api")),
            taken_at(before, swarm_task("t1", "Running 2 hours ago")),
            taken_at(before, swarm_task("t2", "Running 2 hours ago")),
        ],
    )
    .await?;
    assert_eq!(h.swarm_counts("shop").await?, [0, 0, 0, 1, 2, 2, 0, 0]);

    h.swarm_logs(
        "shop",
        &[
            swarm_task("t2", "Running 2 hours ago"),
            swarm_task("t3", "Starting 1 second ago"),
        ],
    )
    .await?;
    assert_eq!(h.swarm_counts("shop").await?, [0, 0, 0, 1, 2, 1, 0, 0]);
    let rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DockerSwarmResource" WHERE "projectId" = $1::uuid AND "kind" = 'Task'"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(rows, 3);
    Ok(())
}
