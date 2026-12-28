//! A serverless function's instances written from telemetry again (#14502), on a live
//! PostgreSQL: the warm environment a resource names (`faas.instance`) is recorded
//! under the function discovery found, as Node's `autoDiscoverServerless` and
//! `ServerlessFunctionInstanceService.recordInstance` did - in one statement, stamped
//! as the ORM's create stamped it, a re-sighting within
//! `INSTANCE_RESIGHTING_WINDOW_MINUTES` writing nothing - and the Instances tab lists
//! it. The cases of the statement are Node's `ServerlessFunctionInstanceRecordPostgres`
//! tests; the resource is what the AWS Lambda layer's resource detector sends.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    AuthorizedIngest, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::decode_metrics_json;
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{
    PgTelemetryServiceStore, TelemetryServiceResolver, TelemetryServiceStore,
    SERVERLESS_INSTANCE_RESIGHTING_WINDOW_MINUTES,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tempfile::{tempdir, TempDir};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the AWS Lambda layer's warm environment says of itself.
const FUNCTION_NAME: &str = "checkout-handler";
const INSTANCE: &str = "2026/11/19/[$LATEST]8f5e2c4d6a7b4e1f9c3d2b1a0e9f8d7c";
const OTHER_INSTANCE: &str = "2026/11/19/[$LATEST]1b2c3d4e5f60718293a4b5c6d7e8f901";

/// An instance as the Instances tab reads it: its name, `lastSeenAt`, `version`,
/// `createdByActorType` and the row version Postgres keeps (`xmin`, which every
/// write of the row moves on).
type InstanceRow = (String, DateTime<Utc>, i32, Option<String>, String);

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _wal: TempDir,
    pool: PgPool,
    wal_path: std::path::PathBuf,
    auth: AuthorizedIngest,
    project_id: String,
}

async fn create_project(pool: &PgPool, name: &str) -> Result<String, sqlx::Error> {
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, $2, $1, 1)"#,
    )
    .bind(&project_id)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = create_project(&pool, "Serverless").await?;
    let wal = tempdir()?;
    let wal_path = wal.path().to_path_buf();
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
        wal_path,
        auth,
        project_id,
    }))
}

impl Harness {
    /// An ingest process of its own: its own resolver, whose fences have let nothing
    /// through yet (another replica, or one whose shared cache was unavailable).
    fn ingest_process(&self, name: &str) -> Result<OtlpIngestService, Box<dyn std::error::Error>> {
        let resolver = Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(self.pool.clone())),
            Arc::new(LocalCacheBackend::new(4096)),
        ));
        let wal_writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(self.wal_path.join(name)),
        ))?);
        Ok(OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::default()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::default()),
            scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
            wal_writer,
            encryption_secret: "serverless-instance-test-secret".to_string(),
            max_wire_bytes: 50 * 1024 * 1024,
            max_decompressed_bytes: 64 * 1024 * 1024,
            service_resolver: resolver,
        })
    }

    async fn metrics(
        &self,
        process: &OtlpIngestService,
        resource: Vec<(&str, &str)>,
    ) -> TestResult {
        let body = json!({ "resourceMetrics": [lambda_metrics(&resource)] }).to_string();
        let request = decode_metrics_json(body.as_bytes())?;
        process
            .ingest_typed_metrics(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    async fn function_id(&self) -> Result<String, Box<dyn std::error::Error>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "ServerlessFunction"
               WHERE "projectId" = $1::uuid AND "functionIdentifier" = $2"#,
        )
        .bind(&self.project_id)
        .bind(FUNCTION_NAME)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// A function's instances, by name.
async fn instances(pool: &PgPool, function_id: &str) -> Result<Vec<InstanceRow>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "instanceName", "lastSeenAt", "version", "createdByActorType", xmin::text
           FROM "ServerlessFunctionInstance"
           WHERE "serverlessFunctionId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "instanceName""#,
    )
    .bind(function_id)
    .fetch_all(pool)
    .await
}

/// The resource the AWS Lambda layer describes a warm environment with, and a gauge
/// its runtime reports.
fn lambda_metrics(resource: &[(&str, &str)]) -> Value {
    let attributes: Vec<Value> = resource
        .iter()
        .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
        .collect();
    json!({
        "resource": { "attributes": attributes },
        "scopeMetrics": [{
            "scope": { "name": "@opentelemetry/instrumentation-runtime-node", "version": "0.12.0" },
            "metrics": [{
                "name": "nodejs.eventloop.utilization",
                "unit": "1",
                "gauge": { "dataPoints": [{
                    "timeUnixNano": "1790298620523629320",
                    "asDouble": 0.12
                }] }
            }]
        }]
    })
}

fn lambda_resource(instance: Option<&'static str>) -> Vec<(&'static str, &'static str)> {
    let mut resource = vec![
        ("cloud.provider", "aws"),
        ("cloud.platform", "aws_lambda"),
        ("cloud.region", "eu-west-1"),
        ("faas.name", FUNCTION_NAME),
        ("faas.version", "$LATEST"),
        ("faas.max_memory", "1024"),
        ("service.name", FUNCTION_NAME),
        ("telemetry.sdk.language", "nodejs"),
    ];
    if let Some(instance) = instance {
        resource.push(("faas.instance", instance));
    }
    resource
}

// --- through the ingest ---

#[tokio::test]
async fn a_warm_environment_is_listed_under_its_function_once_a_fence_window() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let process = h.ingest_process("first")?;

    // The function's first report: the function is discovered, and its environment
    // recorded under it - trimmed, as Node read `faas.instance`.
    let padded = format!("  {INSTANCE}\t");
    let mut resource: Vec<(&str, &str)> = lambda_resource(None);
    resource.push(("faas.instance", padded.as_str()));
    h.metrics(&process, resource).await?;
    let function_id = h.function_id().await?;
    let first = instances(&h.pool, &function_id).await?;
    assert_eq!(first.len(), 1);
    let (name, last_seen, version, actor, _) = first.first().ok_or("no instance")?;
    assert_eq!(name, INSTANCE);
    assert!(*last_seen > Utc::now() - ChronoDuration::minutes(1));
    // Stamped as the ORM's create stamped it: version 1, created by OneUptime itself.
    assert_eq!(*version, 1);
    assert_eq!(actor.as_deref(), Some("System"));

    // The same environment again, at once: behind its fence, nothing is written.
    h.metrics(&process, lambda_resource(Some(INSTANCE))).await?;
    assert_eq!(instances(&h.pool, &function_id).await?, first);

    // Another process, whose fence lets it through: within the resighting window the
    // statement itself writes nothing - the row keeps its version.
    let other_process = h.ingest_process("second")?;
    h.metrics(&other_process, lambda_resource(Some(INSTANCE)))
        .await?;
    assert_eq!(instances(&h.pool, &function_id).await?, first);

    // A new environment is a row of its own.
    h.metrics(&process, lambda_resource(Some(OTHER_INSTANCE)))
        .await?;
    let names: Vec<String> = instances(&h.pool, &function_id)
        .await?
        .into_iter()
        .map(|row| row.0)
        .collect();
    assert_eq!(names, [OTHER_INSTANCE, INSTANCE]);
    Ok(())
}

/// An instance that lives for a few minutes is not missed because one write failed.
#[tokio::test]
async fn an_instance_that_could_not_be_written_is_with_the_next_batch() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let process = h.ingest_process("only")?;
    sqlx::raw_sql(r#"ALTER TABLE "ServerlessFunctionInstance" RENAME TO "Away""#)
        .execute(&h.pool)
        .await?;
    h.metrics(&process, lambda_resource(Some(INSTANCE))).await?;
    sqlx::raw_sql(r#"ALTER TABLE "Away" RENAME TO "ServerlessFunctionInstance""#)
        .execute(&h.pool)
        .await?;
    h.metrics(&process, lambda_resource(Some(INSTANCE))).await?;
    let found = instances(&h.pool, &h.function_id().await?).await?;
    let names: Vec<&str> = found.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(names, [INSTANCE]);
    Ok(())
}

#[tokio::test]
async fn a_resource_that_names_no_instance_or_no_function_records_none() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let process = h.ingest_process("only")?;

    // The function, with no environment named (or one of white space alone).
    h.metrics(&process, lambda_resource(None)).await?;
    let mut blank = lambda_resource(None);
    blank.push(("faas.instance", "   "));
    h.metrics(&process, blank).await?;
    let function_id = h.function_id().await?;
    assert!(instances(&h.pool, &function_id).await?.is_empty());

    // An environment no function is discovered for: a service that names an instance.
    h.metrics(
        &process,
        vec![
            ("service.name", "billing-api"),
            ("faas.instance", INSTANCE),
            ("telemetry.sdk.language", "go"),
        ],
    )
    .await?;
    let total: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ServerlessFunctionInstance" WHERE "projectId" = $1::uuid"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(total, 0);
    Ok(())
}

// --- the statement (Node's `ServerlessFunctionInstanceRecordPostgres` cases) ---

async fn create_function(
    pool: &PgPool,
    project_id: &str,
    name: &str,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "ServerlessFunction"
           (version, "projectId", name, slug, "functionIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1::uuid, $2, $3, $2, 'connected', now()) RETURNING _id::text"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// Moves an instance's last sighting `minutes` into the past.
async fn age(
    pool: &PgPool,
    function_id: &str,
    name: &str,
    minutes: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "ServerlessFunctionInstance"
           SET "lastSeenAt" = "lastSeenAt" - make_interval(mins => $3::int)
           WHERE "serverlessFunctionId" = $1::uuid AND "instanceName" = $2"#,
    )
    .bind(function_id)
    .bind(name)
    .bind(i32::try_from(minutes).unwrap_or(i32::MAX))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_resighting_within_the_window_writes_nothing_and_a_later_one_moves_it_on() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let store = PgTelemetryServiceStore::new(h.pool.clone());
    let function_id = create_function(&h.pool, &h.project_id, FUNCTION_NAME).await?;

    store
        .record_serverless_instance(&h.project_id, &function_id, INSTANCE)
        .await?;
    let first = instances(&h.pool, &function_id).await?;
    assert_eq!(first.len(), 1);

    // Within INSTANCE_RESIGHTING_WINDOW_MINUTES: nothing is written, not even a new
    // version of the row.
    assert_eq!(SERVERLESS_INSTANCE_RESIGHTING_WINDOW_MINUTES, 4);
    store
        .record_serverless_instance(&h.project_id, &function_id, INSTANCE)
        .await?;
    assert_eq!(instances(&h.pool, &function_id).await?, first);
    age(&h.pool, &function_id, INSTANCE, 3).await?;
    let aged = instances(&h.pool, &function_id).await?;
    store
        .record_serverless_instance(&h.project_id, &function_id, INSTANCE)
        .await?;
    assert_eq!(instances(&h.pool, &function_id).await?, aged);

    // Past the window: lastSeenAt, updatedAt and version move on, in one statement.
    age(&h.pool, &function_id, INSTANCE, 2).await?;
    let before = Utc::now();
    store
        .record_serverless_instance(&h.project_id, &function_id, INSTANCE)
        .await?;
    let moved = instances(&h.pool, &function_id).await?;
    let (_, last_seen, version, actor, _) = moved.first().ok_or("no instance")?;
    assert!(*last_seen >= before - ChronoDuration::seconds(5));
    assert_eq!(*version, 2);
    assert_eq!(actor.as_deref(), Some("System"));
    Ok(())
}

#[tokio::test]
async fn three_workers_that_see_a_new_instance_at_once_make_one_row() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let store = PgTelemetryServiceStore::new(h.pool.clone());
    let function_id = create_function(&h.pool, &h.project_id, FUNCTION_NAME).await?;
    let record = || store.record_serverless_instance(&h.project_id, &function_id, INSTANCE);
    tokio::try_join!(record(), record(), record())?;
    let rows = instances(&h.pool, &function_id).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows.first().map(|row| row.2), Some(1));
    Ok(())
}

#[tokio::test]
async fn each_function_and_project_keeps_its_own_instances_and_a_long_name_is_clamped() -> TestResult
{
    let h = ou_testkit::or_skip!(harness().await?);
    let store = PgTelemetryServiceStore::new(h.pool.clone());
    let function_id = create_function(&h.pool, &h.project_id, FUNCTION_NAME).await?;
    let other_function = create_function(&h.pool, &h.project_id, "refund-handler").await?;
    let other_project = create_project(&h.pool, "Another project").await?;
    let foreign_function = create_function(&h.pool, &other_project, FUNCTION_NAME).await?;

    for (project, function) in [
        (&h.project_id, &function_id),
        (&h.project_id, &other_function),
        (&other_project, &foreign_function),
    ] {
        store
            .record_serverless_instance(project, function, INSTANCE)
            .await?;
    }
    store
        .record_serverless_instance(&h.project_id, &function_id, OTHER_INSTANCE)
        .await?;
    for (function, expected) in [
        (&function_id, vec![OTHER_INSTANCE, INSTANCE]),
        (&other_function, vec![INSTANCE]),
        (&foreign_function, vec![INSTANCE]),
    ] {
        let names: Vec<String> = instances(&h.pool, function)
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect();
        assert_eq!(names, expected);
    }

    // A name longer than its column (ShortText, 100) is kept, clamped, where the
    // ORM's create refused it.
    let long_name = format!("{}{}", "e".repeat(100), "-overflow");
    store
        .record_serverless_instance(&h.project_id, &other_function, &long_name)
        .await?;
    let names: Vec<String> = instances(&h.pool, &other_function)
        .await?
        .into_iter()
        .map(|row| row.0)
        .collect();
    assert_eq!(names, [INSTANCE.to_string(), "e".repeat(100)]);
    Ok(())
}
