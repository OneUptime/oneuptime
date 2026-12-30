//! Stores the batches that a Node.js server had accepted and not yet stored when this server took
//! its place (`ou_workers::AcceptedBatchIngest`): the routes that take such requests today are
//! asked to, inside this process, each with a key made for that one request.

use crate::ingest::{ConnectionPushedAlerts, GoogleJwksOidcVerifier};
use crate::probes::ClickHouseInserts;
use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderValue, Request, StatusCode};
use ou_cache::{ServerCache, ValkeyCacheBackend};
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::ClickHouseClient;
use ou_domain_platform::security_connections::SecurityConnections;
use ou_ingest::auth::{
    InMemoryTelemetryKeyStore, SheddingController, TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::product_analytics::BatchStores;
use ou_ingest::pushed_alerts::PUSHED_CONNECTION_HEADER;
use ou_ingest::replay_valkey::ValkeyReplay;
use ou_ingest::rum_metrics::{IngestRumMetricStore, RumMetrics};
use ou_ingest::secondary;
use ou_telemetry::OtlpIngestService;
use ou_workers::{AcceptedBatch, AcceptedBatchIngest, BatchSource, ExecutorDeps};
use std::fmt;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

/// The most that is read of a route's refusal.
const MAX_REFUSAL_BYTES: usize = 16 * 1024;

/// How long it is remembered that a batch's events are stored, while its metric points are not:
/// longer than its job is run again.
const EVENTS_REMEMBERED_FOR_SECONDS: u64 = 24 * 60 * 60;

/// The server's own ingest, for what a Node.js server had accepted.
#[derive(Debug)]
pub(crate) struct AcceptedBatchRoutes {
    /// What the routes work on, with no key: each request brings its own.
    state: TelemetryState,
    inserts: ClickHouseInserts,
    valkey: ValkeyReplay,
}

impl AcceptedBatchRoutes {
    /// The ingest on the stores of `deps`, and on `valkey`, in which such batches wait.
    pub(crate) fn new(
        deps: ExecutorDeps,
        clickhouse: ClickHouseClient,
        valkey: &Arc<ValkeyCacheBackend>,
    ) -> Self {
        let cache: Arc<dyn ServerCache> = valkey.clone();
        let inserts = ClickHouseInserts::new(clickhouse);
        let state = TelemetryState::postgres(
            Arc::new(InMemoryTelemetryKeyStore::new()),
            Arc::new(inserts.clone()),
            deps.pool.clone(),
            cache,
            Arc::new(GoogleJwksOidcVerifier::production()),
            Arc::new(SheddingController::new()),
        )
        .with_pushed_connection_alerts(Arc::new(ConnectionPushedAlerts::new(
            SecurityConnections::new(deps),
        )));
        Self {
            state,
            inserts,
            valkey: ValkeyReplay::new(valkey.client().clone()),
        }
    }

    /// Has the route at `path` store `batch`, with these headers besides the key's.
    async fn ask(
        &self,
        path: &str,
        headers: &[(&'static str, Option<&str>)],
        batch: &AcceptedBatch,
        otlp: &Arc<OtlpIngestService>,
    ) -> Result<(), Refusal> {
        // The sender's own key was checked when its request was accepted.
        let secret = Uuid::new_v4().to_string();
        let keys = InMemoryTelemetryKeyStore::new();
        keys.upsert_key(TelemetryKeyPolicy {
            pinned_service_name: batch.pinned_service_name.clone(),
            ..TelemetryKeyPolicy::server(
                Uuid::new_v4().to_string(),
                batch.project_id.as_str(),
                secret.as_str(),
            )
        });
        let mut state = self.state.clone().with_otlp_service(Arc::clone(otlp));
        state.key_store = Arc::new(keys);

        let mut request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-oneuptime-token", secret);
        for (name, value) in headers {
            // What no header can hold was in none that was sent.
            if let Some(value) = value.and_then(|value| HeaderValue::from_str(value).ok()) {
                request = request.header(*name, value);
            }
        }
        let request = request
            .body(Body::from(batch.body.to_string()))
            .map_err(|error| Refusal {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                said: error.to_string(),
            })?;
        let Ok(answer) = of_kept_rows(secondary::router(state).oneshot(request)).await;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        let said = to_bytes(answer.into_body(), MAX_REFUSAL_BYTES).await;
        Err(Refusal {
            status,
            said: String::from_utf8_lossy(&said.unwrap_or_default()).into_owned(),
        })
    }

    /// Stores what a web page's or an app's recorder sent.
    async fn store_analytics(
        &self,
        batch: &AcceptedBatch,
        otlp: Arc<OtlpIngestService>,
    ) -> Result<(), String> {
        let metrics = RumMetrics::new(Arc::new(IngestRumMetricStore::new(
            Arc::new(self.inserts.clone()),
            Some(otlp),
        )));
        let stored = BatchStores {
            events: &self.inserts,
            metrics: &metrics,
            valkey: &self.valkey,
            remembered_for_seconds: EVENTS_REMEMBERED_FOR_SECONDS,
        }
        .store_queued(&batch.project_id, &batch.body)
        .await;
        // The counts of its events, which nobody else would write.
        metrics.write_all().await;
        stored
    }
}

/// Why a route did not store a batch.
#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    said: String,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.status, self.said)
    }
}

#[async_trait]
impl AcceptedBatchIngest for AcceptedBatchRoutes {
    async fn store(
        &self,
        batch: AcceptedBatch,
        otlp: Arc<OtlpIngestService>,
    ) -> Result<(), String> {
        let service_name = ("x-oneuptime-service-name", batch.service_name.as_deref());
        let (path, format, connection_id) = match &batch.source {
            BatchSource::Syslog => ("/syslog/v1/logs", None, None),
            BatchSource::Fluent => ("/fluentd/v1/logs", None, None),
            BatchSource::KubernetesCost => ("/kubernetes-cost/ingest", None, None),
            BatchSource::SecurityEvents {
                format,
                connection_id,
            } => (
                "/security-events/v1/ingest",
                format.as_deref(),
                connection_id.as_deref(),
            ),
            BatchSource::ProductAnalytics => return self.store_analytics(&batch, otlp).await,
        };
        let format = ("x-oneuptime-security-event-format", format);
        let connection = (PUSHED_CONNECTION_HEADER, connection_id);
        let mut stored = self
            .ask(path, &[service_name, format, connection], &batch, &otlp)
            .await;
        // The connection was deleted since: its alerts are kept as events, and open no case.
        let is_connection_gone = connection_id.is_some()
            && matches!(&stored, Err(refusal) if refusal.status == StatusCode::BAD_REQUEST);
        if is_connection_gone {
            stored = self.ask(path, &[service_name, format], &batch, &otlp).await;
        }
        stored.map_err(|refusal| refusal.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_ingest::rum_metrics::EVENTS;
    use ou_workers::consumers::telemetry::{TelemetryConsumer, TELEMETRY_HANDLER_NAME};
    use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
    use ou_workers::execution::JobDeadline;
    use ou_workers::queues::QueueName;
    use serde_json::{json, Value};
    use std::time::Duration;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// The values of `column` that `project` has in `table`, in order.
    async fn stored(
        clickhouse: &ClickHouseClient,
        project: Uuid,
        (table, column): (&str, &str),
    ) -> TestResult<Vec<String>> {
        let rows: Vec<Value> = clickhouse
            .query_json_rows(&format!(
                "SELECT toString({column}) AS value FROM {table} WHERE projectId = '{project}' ORDER BY value"
            ))
            .await?;
        let values = rows.iter().filter_map(|row| row["value"].as_str());
        Ok(values.map(str::to_owned).collect())
    }

    #[tokio::test]
    async fn what_a_node_server_had_accepted_of_each_protocol_is_stored() -> TestResult {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let tables = [
            "LogItemV3",
            "MetricItemV3",
            "SecurityEventItemV1",
            "KubernetesCostAllocationV1",
            "RumProductAnalyticsEventV1",
        ];
        let (_ch, clickhouse) =
            ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&tables).await?);
        let url = ou_testkit::or_skip!(ou_testkit::service_url("OU_TEST_VALKEY_URL")?);
        let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', $1::text)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let cache = Arc::new(LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool, Arc::new(service), cache)
            .with_clickhouse(clickhouse.clone())
            .with_valkey(Arc::clone(&valkey));
        let ingest = AcceptedBatchRoutes::new(deps.clone(), clickhouse.clone(), &valkey);
        let consumer = TelemetryConsumer::new(deps.with_accepted_batches(Arc::new(ingest)));

        let now = Utc::now();
        let line = format!(
            "<11>1 {} web-1 checkout - - - Disk is full",
            now.to_rfc3339()
        );
        let body_key = format!("telemetry:body:{project}");
        let body = json!({ "messages": [line] }).to_string();
        valkey.set(&body_key, body, Duration::from_secs(60)).await?;
        let at = now.timestamp_millis();
        let jobs = [
            // A body that is not in the job, as Node keeps one it did not compress.
            json!({ "type": "syslog-staged", "bodyKey": body_key, "bodyFormat": "json",
                "bodyEncoding": "none", "productType": "Logs" }),
            json!({ "type": "fluentlogs", "requestBody": {
                "entries": [{ "message": "Card declined", "level": "error" }] } }),
            // Its connection was deleted since.
            json!({ "type": "security-events", "requestBody": {
                "events": [{ "message": "Login from a new place" }],
                "connectionId": Uuid::new_v4() } }),
            json!({ "type": "kubernetes-cost-ingest", "kubernetesCostIngest": { "costPayload": {
                "clusterName": "prod",
                "allocations": [{ "namespace": "payments", "totalCost": 12.5,
                    "windowStart": now, "windowEnd": now }] } } }),
            json!({ "type": "product-analytics-events", "productAnalyticsEvents": {
                "projectId": project, "rumApplicationId": Uuid::new_v4(),
                "batchId": Uuid::new_v4().simple().to_string(), "receivedAtUnixMs": at,
                "countryCode": "SE", "sessionId": "s", "visitorId": "v",
                "identifiedUserKey": "", "userProperties": {},
                "context": { "deviceType": "desktop", "browserName": "Firefox",
                    "osName": "Linux", "appVersion": "" },
                "events": [{ "kind": "custom", "name": "Checkout started", "time": at,
                    "page": "/checkout", "properties": {} }],
                "metrics": [{ "name": "checkout.items", "value": 3, "time": at,
                    "attributes": {} }] } }),
        ];
        for mut job in jobs {
            job["projectId"] = json!(project);
            let context = WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({ "jobName": "ProcessTelemetry", "data": job }),
                JobDeadline::none(),
            );
            let ran = consumer.run(context).await;
            ran.map_err(|error| format!("{}: {error}", job["type"]))?;
        }

        let of = |of| stored(&clickhouse, project, of);
        assert_eq!(
            of(("LogItemV3", "body")).await?,
            ["Card declined", "Disk is full"]
        );
        assert_eq!(
            of(("SecurityEventItemV1", "message")).await?,
            ["Login from a new place"]
        );
        assert_eq!(
            of(("KubernetesCostAllocationV1", "namespace")).await?,
            ["payments"]
        );
        assert_eq!(
            of(("RumProductAnalyticsEventV1", "name")).await?,
            ["Checkout started"]
        );
        let metrics = of(("MetricItemV3", "name")).await?;
        for name in ["checkout.items", EVENTS] {
            assert!(metrics.iter().any(|metric| metric == name), "{metrics:?}");
        }
        // The job's body is gone once it is stored.
        assert_eq!(valkey.get(&body_key).await?, None);
        Ok(())
    }
}
