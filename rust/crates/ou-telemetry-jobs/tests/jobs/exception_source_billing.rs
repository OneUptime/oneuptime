//! An exception is billed with the product it was found in (#6590, #15471): one found in a log
//! with Logs, beside the record, and one found in a span with Traces. A log record carrying an
//! exception and a span with an exception event go through the OTLP ingest on a real
//! PostgreSQL; the write-ahead log is drained into a real ClickHouse as the server drains it;
//! and `TelemetryUsage:MeterTelemetryUsage` runs as the worker runs it, its usage rows read back
//! from PostgreSQL.

use crate::common::{at, clickhouse_with, deps, run_job, write_unchecked, AnyError, FixedClock};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, WalConfig};
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::{decode_logs_json, decode_traces_json};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_telemetry_jobs::telemetry_usage::meter::{MeterTelemetryUsage, METER_TELEMETRY_USAGE};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

/// The tables the meter reads.
const TELEMETRY_TABLES: &[&str] = &[
    "LogItemV3",
    "SpanItemV3",
    "MetricItemV3",
    "ExceptionItemV3",
    "SecurityEventItemV1",
    "ProfileItemV3",
    "ProfileSampleItemV3",
    "ProfileStackV1",
    "RumSessionV1",
];

const STACK: &str = "Error: Something broke\n    at handler (app.js:10:5)";

/// The write-ahead log's directory, removed with the test.
pub struct WalDir(pub PathBuf);

impl Drop for WalDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn string(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

pub fn ingest_service(pool: &PgPool, wal: &WalDir) -> Result<OtlpIngestService, AnyError> {
    Ok(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer: Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(&wal.0),
        ))?),
        encryption_secret: "exception-source-billing".to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            Arc::new(LocalCacheBackend::new(4096)),
        )),
    })
}

pub fn authorized(project_id: Uuid) -> AuthorizedIngest {
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: BatchCount::default(),
    }
}

fn nanos(at: DateTime<Utc>) -> String {
    at.timestamp_nanos_opt().unwrap_or_default().to_string()
}

/// An ERROR record carrying an exception, of the service `checkout`.
fn log_with_exception(at: DateTime<Utc>) -> Value {
    json!({
        "resourceLogs": [{
            "resource": {"attributes": [string("service.name", "checkout")]},
            "scopeLogs": [{"scope": {}, "logRecords": [{
                "timeUnixNano": nanos(at),
                "severityNumber": 17,
                "body": {"stringValue": "Something broke"},
                "attributes": [
                    string("exception.type", "Error"),
                    string("exception.message", "Something broke"),
                    string("exception.stacktrace", STACK),
                    string("http.route", "/checkout"),
                ],
            }]}],
        }],
    })
}

/// A span of the service `checkout` with an exception event.
fn span_with_exception(at: DateTime<Utc>) -> Value {
    let time = nanos(at);
    json!({
        "resourceSpans": [{
            "resource": {"attributes": [string("service.name", "checkout")]},
            "scopeSpans": [{"scope": {}, "spans": [{
                "traceId": "0af7651916cd43dd8448eb211c80319c",
                "spanId": "b7ad6b7169203331",
                "name": "GET /checkout",
                "kind": 2,
                "startTimeUnixNano": time,
                "endTimeUnixNano": time,
                "status": {"code": 2},
                "events": [{
                    "name": "exception",
                    "timeUnixNano": time,
                    "attributes": [
                        string("exception.type", "TypeError"),
                        string("exception.message", "Cannot read properties of undefined"),
                        string("exception.stacktrace", "TypeError: Cannot read properties of undefined\n    at render (view.js:3:1)"),
                    ],
                }],
            }]}],
        }],
    })
}

/// What ClickHouse holds of the project's exception rows that `filter` picks, in bytes.
async fn exception_bytes(
    ch: &ClickHouseClient,
    project_id: Uuid,
    filter: &str,
) -> Result<f64, AnyError> {
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT toFloat64(sum(byteSize(*))) AS b, count() AS n FROM {}.ExceptionItemV3 \
             WHERE projectId = '{project_id}' AND {filter}",
            ch.database()
        ))
        .await?;
    let row = rows.first().ok_or("no sum")?;
    assert_eq!(
        row.get("n").and_then(|n| n
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or(n.as_u64())),
        Some(1),
        "one exception row is {filter}: {rows:?}"
    );
    Ok(row.get("b").and_then(Value::as_f64).unwrap_or(0.0))
}

fn gb(bytes: f64) -> f64 {
    bytes / 1024.0 / 1024.0 / 1024.0
}

fn assert_close(actual: f64, expected: f64, what: &str) {
    let tolerance = expected.abs() * 1e-9 + 1e-15;
    assert!(
        (actual - expected).abs() <= tolerance,
        "{what}: staged {actual}, ClickHouse holds {expected}"
    );
}

#[tokio::test]
async fn an_exception_found_in_a_log_is_billed_with_logs_and_one_found_in_a_span_with_traces(
) -> Result<(), AnyError> {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(TELEMETRY_TABLES).await?);
    let project_id = Uuid::new_v4();
    write_unchecked(
        &pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug, "defaultTelemetryRetentionInDays")
               VALUES ('{project_id}', NOW(), NOW(), 1, 'Shop', 'shop-{}', 15)"#,
            &project_id.simple().to_string()[..8]
        ),
    )
    .await?;

    // Yesterday's telemetry, metered this morning.
    let today = Utc::now().date_naive();
    let yesterday = today - Duration::days(1);
    let sent_at = yesterday
        .and_hms_opt(10, 0, 0)
        .map(|time| time.and_utc())
        .ok_or("no time")?;
    let wal = WalDir(std::env::temp_dir().join(format!("ou-exception-billing-{}", Uuid::new_v4())));
    let service = ingest_service(&pool, &wal)?;
    let auth = authorized(project_id);
    let logs = decode_logs_json(log_with_exception(sent_at).to_string().as_bytes())?;
    let stats = service.ingest_typed_logs(&auth, &logs, None).await?;
    assert_eq!(stats.exception_rows, 1);
    let traces = decode_traces_json(span_with_exception(sent_at).to_string().as_bytes())?;
    let stats = service.ingest_typed_traces(&auth, &traces, None).await?;
    assert_eq!(stats.exception_rows, 1);
    service.wal_writer.flush_and_drain(&ch).await?;

    // As ClickHouse holds them: each says where it was found, the log's none of the record's.
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT message, attributes, primaryEntityId FROM {}.ExceptionItemV3 \
             WHERE projectId = '{project_id}' ORDER BY message",
            ch.database()
        ))
        .await?;
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[1]["message"], json!("Something broke"));
    assert_eq!(
        rows[1]["attributes"],
        json!({"exception.source": "log", "log.severityText": "Error"})
    );
    assert_eq!(rows[0]["attributes"]["exception.source"], json!("span"));
    let service_id = rows[1]["primaryEntityId"]
        .as_str()
        .ok_or("no service")?
        .to_string();

    let mut job_deps = deps(&pool).with_clickhouse(ch.clone());
    job_deps.billing_enabled = false;
    let job = MeterTelemetryUsage::from_deps(&job_deps).with_clock(Arc::new(FixedClock(at(
        chrono::Datelike::year(&today),
        chrono::Datelike::month(&today),
        chrono::Datelike::day(&today),
        8,
        0,
    )?)));
    run_job(&job, METER_TELEMETRY_USAGE, JobDeadline::none()).await??;

    let usage = sqlx::query(
        r#"SELECT "productType", "dataIngestedInGB"::float8 AS gb,
                  "exceptionDataIngestedInGB"::float8 AS exception_gb
           FROM "TelemetryUsageBilling"
           WHERE "projectId" = $1 AND "primaryEntityId" = $2::uuid"#,
    )
    .bind(project_id)
    .bind(&service_id)
    .fetch_all(&pool)
    .await?;
    let of = |product: &str| -> Result<(f64, f64), AnyError> {
        let row = usage
            .iter()
            .find(|row| row.try_get::<String, _>("productType").ok().as_deref() == Some(product))
            .ok_or_else(|| format!("no {product} usage"))?;
        Ok((
            row.try_get("gb")?,
            row.try_get::<Option<f64>, _>("exception_gb")?
                .unwrap_or(-1.0),
        ))
    };

    // Logs bills the exception found in the log record, beside it.
    let log_exception =
        exception_bytes(&ch, project_id, "attributes['exception.source'] = 'log'").await?;
    assert!(log_exception > 0.0);
    let (_, logs_exceptions) = of("Logs")?;
    assert_close(logs_exceptions, gb(log_exception), "Logs' exceptions");

    // Traces bills the one found in the span, and not the log's.
    let span_exception =
        exception_bytes(&ch, project_id, "attributes['exception.source'] != 'log'").await?;
    assert!(span_exception > 0.0);
    let (_, traces_exceptions) = of("Traces")?;
    assert_close(traces_exceptions, gb(span_exception), "Traces' exceptions");
    Ok(())
}
