//! Live PostgreSQL + ClickHouse + Valkey integration tests for AWS CloudWatch Metric Streams
//! Firehose delivery shaping (#15723):
//! - OTLP 1.0 binary and JSON-format Firehose deliveries are stored in ClickHouse `MetricItemV3`
//!   in the exact shape `CloudConnection:Read` writes (`amazonaws.com/<ns>/<metric>`, Gauge for
//!   carried key metrics with the read's statistic and minute start time, `Namespace` +
//!   `Dimensions.*` + connection stamp, splits dropped within and across deliveries, read-only &
//!   uncarried key metrics dropped, non-key metrics kept as Summary with account totals
//!   preserved).
//! - `X-Amz-Firehose-Common-Attributes` persists `templateVersion` and `everyMetric` onto
//!   `CloudConnection.streamSummary` in PostgreSQL.
//! - Per-minute summaries and source freshness land in Valkey `cloud-stream-readings-*` and load
//!   back identically to a five-minute CloudWatch read.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use fred::interfaces::{ClientLike, KeysInterface};
use fred::prelude::{Builder, Config};
use http_body_util::BodyExt;
use ou_db_ch::{
    apply_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient, ClickHouseConfig,
    ClusterTarget, IngestBuffer, LocalDiskWal, WalConfig,
};
use ou_db_pg::testing::fresh_pool;
use ou_ingest::auth::{
    BasicJwtOidcVerifier, IngestionKeyError, SheddingController, TelemetryKeyStore, TelemetryState,
};
use ou_ingest::pg_key_store::PgTelemetryKeyStore;
use ou_ingest::secondary;
use ou_ingest::wire::ProtoWriter;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_telemetry::aws_stream_stack::{
    CLOUD_STREAM_METRICS_ATTRIBUTE, CLOUD_STREAM_TEMPLATE_ATTRIBUTE,
};
use ou_telemetry::cloud_stream_readings::{
    load as load_streamed_readings, streamed_readings_period_key, streamed_readings_sources_key,
    StreamedReadingValue, ValkeyStreamReadingsStore,
};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use ou_telemetry::ingestion_keys::{KeySecrets, PayAsYouGo, PgIngestionKeys, ProjectAdmission};
use ou_telemetry::otlp_codec::{
    encode_metrics_protobuf, AnyValue, KeyValue, OtlpMetric, OtlpMetricData, OtlpMetricsRequest,
    OtlpResource, QuantileValue, ResourceMetrics, ScopeMetrics, SummaryDataPoint,
};
use ou_telemetry::ttl_cache::ManualClock;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct AllowAllBilling;

#[async_trait]
impl PayAsYouGo for AllowAllBilling {
    async fn require(&self, _project_id: &str) -> Result<(), IngestionKeyError> {
        Ok(())
    }
}

fn kv_str(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    }
}

fn frame_otlp_request(req: &OtlpMetricsRequest) -> Vec<u8> {
    let body = encode_metrics_protobuf(req);
    let mut w = ProtoWriter::new();
    w.write_raw_varint(body.len() as u64);
    let mut out = w.into_bytes();
    out.extend_from_slice(&body);
    out
}

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let body: Value = serde_json::from_slice(&bytes)?;
    Ok((status, body))
}

#[tokio::test]
async fn firehose_otlp10_and_json_deliveries_store_in_read_shape_and_record_valkey_readings(
) -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);
    let ch_url = match std::env::var("OU_TEST_CLICKHOUSE_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").is_ok() {
                return Err(
                    "OU_TEST_CLICKHOUSE_URL must be set when OU_TEST_REQUIRE_SERVICES=1".into(),
                );
            }
            return Ok(());
        }
    };
    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").is_ok() {
                return Err(
                    "OU_TEST_VALKEY_URL must be set when OU_TEST_REQUIRE_SERVICES=1".into(),
                );
            }
            return Ok(());
        }
    };

    let db_name = format!("ou_test_fh_{}", Uuid::new_v4().simple());
    let admin_client = ClickHouseClient::new(ClickHouseConfig::new(&ch_url))?;
    admin_client
        .execute_on_server(&format!("CREATE DATABASE IF NOT EXISTS {db_name}"))
        .await?;
    let target = ClusterTarget::new(&db_name, "oneuptime", None)?;
    apply_clickhouse_baseline(&admin_client, ClickHouseBaseline::embedded()?, &target).await?;
    let mut db_cfg = ClickHouseConfig::new(&ch_url);
    db_cfg.database = db_name.clone();
    let ch_client = ClickHouseClient::new(db_cfg)?;

    let wal_dir = tempdir()?;
    let wal = Arc::new(LocalDiskWal::open(WalConfig::new(wal_dir.path()))?);

    let valkey_client = Builder::from_config(Config::from_url(&valkey_url)?).build()?;
    valkey_client.init().await?;

    // Seed project + AWS CloudConnection with stream key hash in real Postgres.
    let project_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let raw_secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let stream_key = format!("oucs_{conn_id}_{raw_secret}");
    let key_hash = hex::encode(Sha256::digest(stream_key.as_bytes()));
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Firehose Parity Co', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("fh-parity-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudConnection"
             ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled",
              "streamKeyCreatedAt", "streamKeyHashes", "version")
           VALUES ($1, $2, 'Production AWS', 'aws', '{}', '{}', true, $3, $4, 1)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(now)
    .bind(json!({
        "current": { "hash": key_hash, "createdAt": now.to_rfc3339() },
        "previous": []
    }))
    .execute(&pool)
    .await?;

    let clock = ManualClock::new();
    let admission = Arc::new(ProjectAdmission::new(
        pool.clone(),
        Arc::new(AllowAllBilling),
        clock.clone(),
    ));
    let keys = Arc::new(PgIngestionKeys::new(
        pool.clone(),
        KeySecrets::new("fh-parity-secret", None),
        None,
        None,
        admission,
        clock,
    ));
    let cluster_key = Arc::new(ClusterKeyAuthorization::new(
        Some("fh-cluster-secret".to_string()),
        "fh-signing-secret",
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::default(),
    ));
    let pg_key_store = Arc::new(PgTelemetryKeyStore::new(keys, None, None, cluster_key));
    let state = TelemetryState::postgres(
        pg_key_store.clone(),
        Arc::clone(&wal) as Arc<dyn IngestBuffer>,
        pool.clone(),
        Some(valkey_client.clone()),
        Arc::new(BasicJwtOidcVerifier::new()),
        Arc::new(SheddingController::new()),
    );
    let app = secondary::router(state);

    let account_id = "123456789012";
    let region = "us-east-1";
    let period_ms: i64 = (now.timestamp_millis() / 300_000) * 300_000;
    let minute_0_ns: u64 = (period_ms as u64) * 1_000_000;
    let minute_1_ns: u64 = ((period_ms + 60_000) as u64) * 1_000_000;

    let common_attrs_t2_all = json!({
        "commonAttributes": {
            CLOUD_STREAM_TEMPLATE_ATTRIBUTE: "2",
            CLOUD_STREAM_METRICS_ATTRIBUTE: "all"
        }
    })
    .to_string();

    // 1. OTLP 1.0 delivery carrying:
    //    - EC2 CPUUtilization (key metric -> Gauge Average = 50/4 = 12.5 at minute start)
    //    - EC2 CPUCreditBalance (template-2 key metric -> Gauge Average = 390/5 = 78.0)
    //    - ACM DaysToExpiry (daily read-only metric -> dropped!)
    //    - Lambda Invocations (function aggregate 120 kept; alias split 100 & account total 500 dropped!)
    //    - Lambda ProvisionedConcurrentExecutions (non-key -> stays Summary; total 9 + fn 8 kept, split 6 dropped!)
    let otlp_req = OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: vec![
                    kv_str("service.name", "forged-name"),
                    kv_str("cloud.provider", "gcp"),
                    kv_str("cloud.account.id", account_id),
                    kv_str("cloud.region", region),
                ],
                dropped_attributes_count: 0,
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![
                    OtlpMetric {
                        name: "amazonaws.com/AWS/EC2/CPUUtilization".to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Summary(vec![SummaryDataPoint {
                            attributes: vec![
                                kv_str("Namespace", "AWS/EC2"),
                                kv_str("MetricName", "CPUUtilization"),
                                KeyValue {
                                    key: "Dimensions".to_string(),
                                    value: AnyValue::KvList(vec![kv_str(
                                        "InstanceId",
                                        "i-stream1",
                                    )]),
                                },
                            ],
                            start_time_unix_nano: minute_0_ns,
                            time_unix_nano: minute_1_ns,
                            count: 4,
                            sum: 50.0,
                            quantile_values: vec![
                                QuantileValue {
                                    quantile: 0.0,
                                    value: 5.0,
                                },
                                QuantileValue {
                                    quantile: 1.0,
                                    value: 25.0,
                                },
                            ],
                            flags: 0,
                        }]),
                    },
                    OtlpMetric {
                        name: "amazonaws.com/AWS/EC2/CPUCreditBalance".to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Summary(vec![SummaryDataPoint {
                            attributes: vec![
                                kv_str("Namespace", "AWS/EC2"),
                                kv_str("MetricName", "CPUCreditBalance"),
                                KeyValue {
                                    key: "Dimensions".to_string(),
                                    value: AnyValue::KvList(vec![kv_str(
                                        "InstanceId",
                                        "i-stream1",
                                    )]),
                                },
                            ],
                            start_time_unix_nano: minute_0_ns,
                            time_unix_nano: minute_1_ns,
                            count: 5,
                            sum: 390.0,
                            quantile_values: Vec::new(),
                            flags: 0,
                        }]),
                    },
                    OtlpMetric {
                        name: "amazonaws.com/AWS/CertificateManager/DaysToExpiry".to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Summary(vec![SummaryDataPoint {
                            attributes: vec![
                                kv_str("Namespace", "AWS/CertificateManager"),
                                kv_str("MetricName", "DaysToExpiry"),
                                KeyValue {
                                    key: "Dimensions".to_string(),
                                    value: AnyValue::KvList(vec![kv_str(
                                        "CertificateArn",
                                        "arn:aws:acm:us-east-1:123456789012:certificate/abc",
                                    )]),
                                },
                            ],
                            start_time_unix_nano: minute_0_ns,
                            time_unix_nano: minute_1_ns,
                            count: 1,
                            sum: 41.0,
                            quantile_values: Vec::new(),
                            flags: 0,
                        }]),
                    },
                    OtlpMetric {
                        name: "amazonaws.com/AWS/Lambda/Invocations".to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Summary(vec![
                            SummaryDataPoint {
                                attributes: vec![
                                    kv_str("Namespace", "AWS/Lambda"),
                                    kv_str("MetricName", "Invocations"),
                                    KeyValue {
                                        key: "Dimensions".to_string(),
                                        value: AnyValue::KvList(Vec::new()),
                                    },
                                ],
                                start_time_unix_nano: minute_0_ns,
                                time_unix_nano: minute_1_ns,
                                count: 1,
                                sum: 500.0,
                                quantile_values: Vec::new(),
                                flags: 0,
                            },
                            SummaryDataPoint {
                                attributes: vec![
                                    kv_str("Namespace", "AWS/Lambda"),
                                    kv_str("MetricName", "Invocations"),
                                    KeyValue {
                                        key: "Dimensions".to_string(),
                                        value: AnyValue::KvList(vec![
                                            kv_str("FunctionName", "checkout"),
                                            kv_str("Resource", "checkout:live"),
                                        ]),
                                    },
                                ],
                                start_time_unix_nano: minute_0_ns,
                                time_unix_nano: minute_1_ns,
                                count: 1,
                                sum: 100.0,
                                quantile_values: Vec::new(),
                                flags: 0,
                            },
                            SummaryDataPoint {
                                attributes: vec![
                                    kv_str("Namespace", "AWS/Lambda"),
                                    kv_str("MetricName", "Invocations"),
                                    KeyValue {
                                        key: "Dimensions".to_string(),
                                        value: AnyValue::KvList(vec![kv_str(
                                            "FunctionName",
                                            "checkout",
                                        )]),
                                    },
                                ],
                                start_time_unix_nano: minute_0_ns,
                                time_unix_nano: minute_1_ns,
                                count: 1,
                                sum: 120.0,
                                quantile_values: Vec::new(),
                                flags: 0,
                            },
                        ]),
                    },
                    OtlpMetric {
                        name: "amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions"
                            .to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Summary(vec![
                            SummaryDataPoint {
                                attributes: vec![
                                    kv_str("Namespace", "AWS/Lambda"),
                                    kv_str("MetricName", "ProvisionedConcurrentExecutions"),
                                    KeyValue {
                                        key: "Dimensions".to_string(),
                                        value: AnyValue::KvList(Vec::new()),
                                    },
                                ],
                                start_time_unix_nano: minute_0_ns,
                                time_unix_nano: minute_1_ns,
                                count: 1,
                                sum: 9.0,
                                quantile_values: Vec::new(),
                                flags: 0,
                            },
                            SummaryDataPoint {
                                attributes: vec![
                                    kv_str("Namespace", "AWS/Lambda"),
                                    kv_str("MetricName", "ProvisionedConcurrentExecutions"),
                                    KeyValue {
                                        key: "Dimensions".to_string(),
                                        value: AnyValue::KvList(vec![kv_str(
                                            "FunctionName",
                                            "checkout",
                                        )]),
                                    },
                                ],
                                start_time_unix_nano: minute_0_ns,
                                time_unix_nano: minute_1_ns,
                                count: 1,
                                sum: 8.0,
                                quantile_values: Vec::new(),
                                flags: 0,
                            },
                            SummaryDataPoint {
                                attributes: vec![
                                    kv_str("Namespace", "AWS/Lambda"),
                                    kv_str("MetricName", "ProvisionedConcurrentExecutions"),
                                    KeyValue {
                                        key: "Dimensions".to_string(),
                                        value: AnyValue::KvList(vec![
                                            kv_str("FunctionName", "checkout"),
                                            kv_str("Resource", "checkout:live"),
                                        ]),
                                    },
                                ],
                                start_time_unix_nano: minute_0_ns,
                                time_unix_nano: minute_1_ns,
                                count: 1,
                                sum: 6.0,
                                quantile_values: Vec::new(),
                                flags: 0,
                            },
                        ]),
                    },
                ],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let otlp_b64 = BASE64_STD.encode(frame_otlp_request(&otlp_req));

    // 2. JSON-format metric line in the same delivery (minute 1 of EC2 CPUUtilization + Lambda
    //    Duration Average = 1500/5 = 300ms, plus a split that must be dropped!).
    let json_lines = [
        json!({
            "metric_stream_name": "OneUptime-stream",
            "account_id": account_id,
            "region": region,
            "namespace": "AWS/EC2",
            "metric_name": "CPUUtilization",
            "dimensions": { "InstanceId": "i-stream1" },
            "timestamp": period_ms + 60_000,
            "value": { "min": 10.0, "max": 30.0, "sum": 110.0, "count": 4.0 },
            "unit": "Percent"
        })
        .to_string(),
        json!({
            "metric_stream_name": "OneUptime-stream",
            "account_id": account_id,
            "region": region,
            "namespace": "AWS/Lambda",
            "metric_name": "Duration",
            "dimensions": { "FunctionName": "checkout" },
            "timestamp": period_ms,
            "value": { "min": 100.0, "max": 900.0, "sum": 1500.0, "count": 5.0 },
            "unit": "Milliseconds"
        })
        .to_string(),
        json!({
            "metric_stream_name": "OneUptime-stream",
            "account_id": account_id,
            "region": region,
            "namespace": "AWS/Lambda",
            "metric_name": "Duration",
            "dimensions": { "FunctionName": "checkout", "Resource": "checkout:live" },
            "timestamp": period_ms,
            "value": { "min": 100.0, "max": 900.0, "sum": 1500.0, "count": 5.0 },
            "unit": "Milliseconds"
        })
        .to_string(),
    ]
    .join("\n");
    let json_b64 = BASE64_STD.encode(json_lines.as_bytes());

    let (st, resp) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/metrics")
            .header("x-amz-firehose-access-key", &stream_key)
            .header("x-amz-firehose-request-id", "fh-parity-1")
            .header("x-amz-firehose-common-attributes", &common_attrs_t2_all)
            .body(Body::from(
                json!({
                    "requestId": "fh-parity-1",
                    "records": [{ "data": otlp_b64 }, { "data": json_b64 }]
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "delivery 1 failed: {resp}");

    // 3. Follow-up delivery containing ONLY a Lambda Invocations alias split -> must be dropped
    //    because StreamedSeriesMemory remembers the 1-dimension function aggregate!
    let split_only = json!({
        "account_id": account_id,
        "region": region,
        "namespace": "AWS/Lambda",
        "metric_name": "Invocations",
        "dimensions": { "FunctionName": "checkout", "Resource": "checkout:live" },
        "timestamp": period_ms + 120_000,
        "value": { "min": 99.0, "max": 99.0, "sum": 99.0, "count": 1.0 },
        "unit": "Count"
    })
    .to_string();
    let (st, resp) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/metrics")
            .header("x-amz-firehose-access-key", &stream_key)
            .header("x-amz-firehose-request-id", "fh-parity-2")
            .header("x-amz-firehose-common-attributes", &common_attrs_t2_all)
            .body(Body::from(
                json!({
                    "requestId": "fh-parity-2",
                    "records": [{ "data": BASE64_STD.encode(split_only.as_bytes()) }]
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "delivery 2 failed: {resp}");

    // Flush WAL into live ClickHouse and streamSummary into live Postgres.
    let report = ch_client.flush_wal_detailed(wal.as_ref()).await?;
    assert_eq!(report.dead_lettered_records, 0);
    pg_key_store.flush_cloud_stream_activity().await;

    let rows: Vec<Value> = ch_client
        .query_json_rows(&format!(
            "SELECT name, metricPointType, value, sum, count, timeUnixNano, startTimeUnixNano, attributes \
             FROM MetricItemV3 WHERE projectId = '{project_id}' ORDER BY name, timeUnixNano, value"
        ))
        .await?;

    let summary: Value =
        sqlx::query_scalar(r#"SELECT "streamSummary" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(conn_id)
            .fetch_one(&pool)
            .await?;

    let valkey_store = ValkeyStreamReadingsStore::new(valkey_client.clone());
    let settled_now =
        DateTime::<Utc>::from_timestamp_millis(period_ms + 10 * 60_000).ok_or("bad ts")?;
    let loaded = load_streamed_readings(&valkey_store, &conn_id.to_string(), settled_now).await;

    // Clean up external state (Valkey keys + temporary ClickHouse DB) before asserting.
    let _: i64 = valkey_client
        .del(vec![
            streamed_readings_period_key(&conn_id.to_string(), period_ms),
            streamed_readings_sources_key(&conn_id.to_string()),
        ])
        .await?;
    valkey_client.quit().await?;
    let _ = admin_client
        .execute_on_server(&format!("DROP DATABASE IF EXISTS {db_name}"))
        .await;

    // 1. Postgres CloudConnection.streamSummary assertions
    let src = &summary["metricSources"][0];
    assert_eq!(src["accountId"], account_id);
    assert_eq!(src["region"], region);
    assert_eq!(src["templateVersion"], 2);
    assert_eq!(src["everyMetric"], true);
    let ns_list: Vec<&str> = src["namespaces"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert!(ns_list.contains(&"AWS/EC2"), "{ns_list:?}");
    assert!(ns_list.contains(&"AWS/Lambda"), "{ns_list:?}");

    // 2. ClickHouse MetricItemV3 assertions (7 rows total, exact read shape!)
    assert_eq!(rows.len(), 7, "unexpected rows: {rows:#?}");
    assert!(!rows.iter().any(|r| r["name"]
        .as_str()
        .is_some_and(|n| n.contains("DaysToExpiry"))));

    let cpu_rows: Vec<&Value> = rows
        .iter()
        .filter(|r| r["name"] == "amazonaws.com/AWS/EC2/CPUUtilization")
        .collect();
    assert_eq!(cpu_rows.len(), 2);
    assert_eq!(cpu_rows[0]["metricPointType"], "Gauge");
    assert_eq!(cpu_rows[0]["value"], 12.5);
    let read_u64 = |v: &Value| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
    };
    assert_eq!(read_u64(&cpu_rows[0]["timeUnixNano"]), Some(minute_0_ns));
    assert_eq!(
        read_u64(&cpu_rows[0]["startTimeUnixNano"]),
        Some(minute_0_ns)
    );
    assert_eq!(cpu_rows[0]["attributes"]["resource.cloud.provider"], "aws");
    assert_eq!(
        cpu_rows[0]["attributes"]["resource.oneuptime.cloud.connection.id"],
        conn_id.to_string()
    );
    assert_eq!(
        cpu_rows[0]["attributes"]["resource.cloud.account.id"],
        account_id
    );
    assert_eq!(cpu_rows[0]["attributes"]["resource.cloud.region"], region);
    assert_eq!(cpu_rows[0]["attributes"]["Namespace"], "AWS/EC2");
    assert_eq!(
        cpu_rows[0]["attributes"]["Dimensions.InstanceId"],
        "i-stream1"
    );
    assert_ne!(
        cpu_rows[0]["attributes"]["resource.service.name"],
        "forged-name"
    );
    assert_eq!(cpu_rows[1]["metricPointType"], "Gauge");
    assert_eq!(cpu_rows[1]["value"], 27.5);

    let inv_rows: Vec<&Value> = rows
        .iter()
        .filter(|r| r["name"] == "amazonaws.com/AWS/Lambda/Invocations")
        .collect();
    assert_eq!(inv_rows.len(), 1);
    assert_eq!(inv_rows[0]["metricPointType"], "Gauge");
    assert_eq!(inv_rows[0]["value"], 120.0);

    let prov_rows: Vec<&Value> = rows
        .iter()
        .filter(|r| r["name"] == "amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions")
        .collect();
    assert_eq!(prov_rows.len(), 2);
    assert!(prov_rows.iter().all(|r| r["metricPointType"] == "Summary"));
    let mut prov_sums: Vec<f64> = prov_rows.iter().filter_map(|r| r["sum"].as_f64()).collect();
    prov_sums.sort_by(|a, b| a.total_cmp(b));
    assert_eq!(prov_sums, vec![8.0, 9.0]);

    // 3. Valkey CloudStreamReadings assertions
    assert!(loaded
        .fresh_sources
        .contains(&format!("{account_id}|{region}")));
    let ec2_resource = MonitoredResource::of(
        "amazonaws.com/AWS/EC2/CPUUtilization",
        &BTreeMap::from([
            ("Namespace".to_string(), "AWS/EC2".to_string()),
            ("Dimensions.InstanceId".to_string(), "i-stream1".to_string()),
            (
                "resource.cloud.account.id".to_string(),
                account_id.to_string(),
            ),
            ("resource.cloud.region".to_string(), region.to_string()),
        ]),
    )
    .ok_or("expected EC2 MonitoredResource")?;
    let ec2_id = ec2_resource.identifier().to_lowercase();
    let ec2_cpu = loaded
        .readings
        .get(&ec2_id)
        .and_then(|entry| entry.readings.get("aws/ec2/cpuutilization"));
    assert_eq!(
        ec2_cpu,
        Some(&StreamedReadingValue {
            value: 20.0, // (50 + 110) / (4 + 4)
            time: DateTime::<Utc>::from_timestamp_millis(period_ms)
                .ok_or("bad ts")?
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        })
    );

    Ok(())
}
