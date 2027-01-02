//! What every test here runs on: a project in a database of its own, and the ingest.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::testing::each_server_cache;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend, ServerCache};
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    AuthorizedIngest, BudgetSignal, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::inventory::heartbeat;
use ou_telemetry::otlp_codec::{decode_logs_json, decode_metrics_json, decode_traces_json};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tempfile::{tempdir, TempDir};
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One reading: its metric, its value, and its own labels.
pub type Reading<'a> = (&'a str, f64, &'a [(&'a str, &'a str)]);

pub struct Harness {
    _db: ou_testkit::TestPgDatabase,
    _wal: TempDir,
    pub pool: PgPool,
    pub project_id: String,
    wal_path: std::path::PathBuf,
    service: OtlpIngestService,
    auth: AuthorizedIngest,
    /// Where a batch leaves what it says for those after it.
    pub cache: Arc<dyn ServerCache>,
}

/// Runs `test` on a server without Valkey, whose own process is its cache, and on one with it.
/// A part whose batches leave something for those after them does the same on both.
pub async fn on_each_server(test: impl AsyncFn(Harness) -> TestResult) -> TestResult {
    for cache in each_server_cache().await? {
        eprintln!("on a server with {cache:?}");
        test(ou_testkit::or_skip!(harness_with(cache).await?)).await?;
    }
    Ok(())
}

/// A server without Valkey. None where the test Postgres is not there.
pub async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    harness_of(&Uuid::new_v4().to_string()).await
}

/// A server without Valkey, whose project is `project_id`.
pub async fn harness_of(project_id: &str) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    server_of(project_id, Arc::new(LocalCacheBackend::new(10_000))).await
}

/// A server whose cache is `cache`.
async fn harness_with(
    cache: Arc<dyn ServerCache>,
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    server_of(&Uuid::new_v4().to_string(), cache).await
}

async fn server_of(
    project_id: &str,
    cache: Arc<dyn ServerCache>,
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    ou_telemetry::server_cache::configure(Arc::clone(&cache));
    let project_id = project_id.to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Inventories', $1, 1)"#,
    )
    .bind(&project_id)
    .execute(&pool)
    .await?;
    let wal = tempdir()?;
    let wal_path = wal.path().to_path_buf();
    let service = ingest_process(&pool, &wal_path.join("first"), a_cache_of_its_own())?;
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
        project_id,
        wal_path,
        service,
        auth,
        cache,
    }))
}

fn a_cache_of_its_own() -> Arc<dyn CacheBackend> {
    Arc::new(LocalCacheBackend::new(4096))
}

/// What an ingest process leaves for its next window: all but the fences of this one.
struct WithoutFences(LocalCacheBackend);

#[async_trait]
impl CacheBackend for WithoutFences {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.0.get(key).await
    }

    async fn set(
        &self,
        key: &str,
        value: String,
        ttl: std::time::Duration,
    ) -> Result<(), CacheError> {
        if key.starts_with("otel-maintenance-fence-") {
            return Ok(());
        }
        self.0.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.0.delete(key).await
    }
}

/// The cache of an ingest process whose windows a test opens with [`Harness::next_window`].
pub fn cache_between_windows() -> Arc<dyn CacheBackend> {
    Arc::new(WithoutFences(LocalCacheBackend::new(4096)))
}

/// An ingest process of its own, whose fences have let nothing through yet.
fn ingest_process(
    pool: &PgPool,
    wal: &std::path::Path,
    shared: Arc<dyn CacheBackend>,
) -> Result<OtlpIngestService, Box<dyn std::error::Error>> {
    Ok(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(wal),
        ))?),
        encryption_secret: "inventory-test-secret".to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            shared,
        )),
    })
}

/// `at` as OTLP writes a time.
pub fn nanos(at: DateTime<Utc>) -> String {
    at.timestamp_nanos_opt().unwrap_or_default().to_string()
}

pub fn minutes_ago(minutes: i64) -> DateTime<Utc> {
    Utc::now() - Duration::minutes(minutes)
}

pub fn attributes(values: &[(&str, &str)]) -> Value {
    Value::Array(
        values
            .iter()
            .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
            .collect(),
    )
}

/// One resource's metrics: each reading a gauge of one point, taken at `at`.
pub fn resource_metrics(
    resource: &[(&str, &str)],
    readings: &[Reading<'_>],
    at: DateTime<Utc>,
) -> Value {
    let metrics: Vec<Value> = readings
        .iter()
        .map(|(name, value, labels)| {
            json!({ "name": name, "gauge": { "dataPoints": [{
                "timeUnixNano": nanos(at),
                "asDouble": value,
                "attributes": attributes(labels),
            }] } })
        })
        .collect();
    json!({
        "resource": { "attributes": attributes(resource) },
        "scopeMetrics": [{ "scope": { "name": "test" }, "metrics": metrics }],
    })
}

impl Harness {
    /// Another ingest process, as another replica is: none of the first one's fences.
    pub fn restart(&mut self) -> TestResult {
        self.next_window(&a_cache_of_its_own())
    }

    /// The ingest process five minutes later: its fences are open again, and what else it left in
    /// `cache` ([`cache_between_windows`]) is there.
    pub fn next_window(&mut self, cache: &Arc<dyn CacheBackend>) -> TestResult {
        let next = self.wal_path.join(Uuid::new_v4().to_string());
        self.service = ingest_process(&self.pool, &next, Arc::clone(cache))?;
        Ok(())
    }

    /// Everything is sent with a key of this type from here on.
    pub fn use_key_of(&mut self, key_type: TelemetryIngestionKeyType) {
        self.auth.policy.key_type = key_type;
    }

    /// What the ingest reads of each project's pipelines and drop filters.
    pub fn set_pipeline_config(
        &mut self,
        provider: Arc<dyn ou_telemetry::otlp_http::PipelineConfigProvider>,
    ) {
        self.service.pipeline_config = provider;
    }

    pub async fn metrics(&self, resource_metrics: Vec<Value>) -> TestResult {
        let body = json!({ "resourceMetrics": resource_metrics }).to_string();
        let request = decode_metrics_json(body.as_bytes())?;
        self.service
            .ingest_typed_metrics(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    pub async fn metrics_arrived_at(
        &self,
        resource_metrics: Vec<Value>,
        received_at: Option<DateTime<Utc>>,
    ) -> TestResult {
        let body = json!({ "resourceMetrics": resource_metrics }).to_string();
        self.service
            .ingest_decoded_signal_at(
                &self.auth,
                BudgetSignal::Metrics,
                false,
                body.as_bytes(),
                None,
                received_at,
            )
            .await?;
        Ok(())
    }

    /// One resource's readings, taken now.
    pub async fn scrape(&self, resource: &[(&str, &str)], readings: &[Reading<'_>]) -> TestResult {
        self.metrics(vec![resource_metrics(resource, readings, Utc::now())])
            .await
    }

    /// Resources' log lines, as an OTLP request holds them.
    pub async fn logs(&self, resource_logs: Vec<Value>) -> TestResult {
        let body = json!({ "resourceLogs": resource_logs }).to_string();
        let request = decode_logs_json(body.as_bytes())?;
        self.service
            .ingest_typed_logs(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    /// One resource's log line.
    pub async fn log(&self, resource: &[(&str, &str)], body: &str) -> TestResult {
        let body = json!({ "resourceLogs": [{
            "resource": { "attributes": attributes(resource) },
            "scopeLogs": [{ "logRecords": [{
                "timeUnixNano": nanos(Utc::now()),
                "body": { "stringValue": body },
            }] }]
        }] })
        .to_string();
        let request = decode_logs_json(body.as_bytes())?;
        self.service
            .ingest_typed_logs(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    /// One resource's span.
    pub async fn span(&self, resource: &[(&str, &str)]) -> TestResult {
        let now = Utc::now();
        let body = json!({ "resourceSpans": [{
            "resource": { "attributes": attributes(resource) },
            "scopeSpans": [{ "spans": [{
                "traceId": Uuid::new_v4().simple().to_string(),
                "spanId": &Uuid::new_v4().simple().to_string()[..16],
                "name": "GET /",
                "kind": 2,
                "startTimeUnixNano": nanos(now - Duration::milliseconds(5)),
                "endTimeUnixNano": nanos(now),
            }] }]
        }] })
        .to_string();
        let request = decode_traces_json(body.as_bytes())?;
        self.service
            .ingest_typed_traces(&self.auth, &request, None)
            .await?;
        Ok(())
    }

    /// The rows `sql` answers, each as a JSON object. `$1` is the project's id.
    pub async fn rows(&self, sql: &str) -> Result<Vec<Value>, sqlx::Error> {
        let sql = format!("SELECT to_jsonb(r) FROM ({sql}) r");
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(Uuid::parse_str(&self.project_id).unwrap_or_default())
            .fetch_all(&self.pool)
            .await
    }

    /// The one row `sql` answers.
    pub async fn row(&self, sql: &str) -> Result<Value, Box<dyn std::error::Error>> {
        let mut rows = self.rows(sql).await?;
        match rows.len() {
            1 => Ok(rows.remove(0)),
            count => Err(format!("{count} rows for {sql}: {rows:?}").into()),
        }
    }

    pub async fn count(&self, table: &str) -> Result<i64, sqlx::Error> {
        let sql = format!(r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1::uuid"#);
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(&self.project_id)
            .fetch_one(&self.pool)
            .await
    }

    /// The rows this process stored in a ClickHouse table, as it handed them to its
    /// write-ahead log.
    pub async fn stored(&self, table: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let writer = &self.service.wal_writer;
        writer.flush_all_to_wal().await?;
        let mut rows = Vec::new();
        for (_, record) in writer.wal().read_all_sync()? {
            if record.table == table {
                for line in record.payload.split(|byte| *byte == b'\n') {
                    if !line.is_empty() {
                        rows.push(serde_json::from_slice(line)?);
                    }
                }
            }
        }
        Ok(rows)
    }

    /// Deletes keys a test made in the server's cache, best effort.
    pub async fn forget_keys(&self, keys: &[String]) {
        for key in keys {
            let _ = self.cache.delete(key).await;
        }
    }

    /// Removes the gates the parent's row was written through, so its next snapshot is
    /// written at once.
    pub async fn open_gates(&self, namespace: &str, id: &str) {
        for suffix in ["", "-fingerprint", "-write-window"] {
            let key = format!("{namespace}{suffix}-{id}");
            let _ = self.cache.delete(&key).await;
        }
        heartbeat::clear_memo();
    }
}

/// The text of `row`'s `key`.
pub fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Checks the columns of `row` that `expected` names.
#[track_caller]
pub fn says(row: &Value, expected: &Value) {
    for (column, value) in expected.as_object().into_iter().flatten() {
        assert_eq!(row.get(column), Some(value), "{column} of {row}");
    }
}
