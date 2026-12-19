//! Live PostgreSQL tests of a cloud connection's read of Google Cloud (`CloudConnection:Read`,
//! #14927), against a fake Google - its token endpoint and Cloud Monitoring - as Node's
//! `GcpCloudConnector.read` reads a project:
//! - every resource type's first key metric is asked of the project; a type it reports has
//!   its other metrics asked in a pass of its own, and a VM's Ops Agent its own metrics in
//!   the next;
//! - the resources the series are about are kept, under the project, and their metrics
//!   reach the metrics ingest as the receiver writes them;
//! - a metric Google refuses is a warning, and the others are read;
//! - the next read asks the types the project has in one pass, from where the last stopped;
//! - a metric a person added for the VMs' type is asked of the project once it has VMs, and one
//!   added for one VM alone is asked narrowed to that VM's own series;
//! - one split by a label is read for each VM's busiest values, learned by a PromQL topk and kept
//!   an hour; where PromQL cannot rank it, they are learned from the hour's list, said, and the
//!   refusal remembered.

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::{ExecutorDeps, TelemetryImporter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-reads-gcp-test-secret";
const PROJECT: &str = "shop-prod-123";
const CPU: &str = "compute.googleapis.com/instance/cpu/utilization";
const RECEIVED: &str = "compute.googleapis.com/instance/network/received_bytes_count";
const AGENT_MEMORY: &str = "agent.googleapis.com/memory/percent_used";
const AGENT_DISK: &str = "agent.googleapis.com/disk/percent_used";
const SQL_CPU: &str = "cloudsql.googleapis.com/database/cpu/utilization";
const UPTIME: &str = "compute.googleapis.com/instance/uptime";
const GUEST_MEMORY: &str = "compute.googleapis.com/guest/memory/bytes_used";
const SPLIT: &str = "custom.googleapis.com/requests";

/// A call Cloud Monitoring was asked: the metric type of its filter, and its start.
#[derive(Debug, Clone, PartialEq)]
struct Asked {
    metric_type: String,
    start: String,
}

#[derive(Default)]
struct FakeGoogle {
    asked: Mutex<Vec<Asked>>,
    /// Each call's whole filter.
    filters: Mutex<Vec<String>>,
    /// Each call's whole query.
    queries: Mutex<Vec<HashMap<String, String>>>,
    /// The PromQL queries asked.
    promql: Mutex<Vec<String>>,
    /// PromQL refuses to rank.
    refuse_promql: Mutex<bool>,
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// The metric type a filter names (`metric.type="..."`).
fn metric_type_of(filter: &str) -> String {
    filter
        .split("metric.type=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_default()
        .to_string()
}

/// The codes a VM answered requests with, the busiest first.
const CODES: [&str; 12] = [
    "200", "201", "202", "203", "204", "205", "206", "207", "208", "209", "210", "211",
];

async fn handle(
    State(fake): State<Arc<FakeGoogle>>,
    uri: Uri,
    body: axum::body::Bytes,
) -> Response {
    let path = uri.path().to_string();
    if path == format!("/gcp-prometheus/projects/{PROJECT}/location/global/prometheus/api/v1/query")
    {
        let form: HashMap<String, String> =
            url::form_urlencoded::parse(&body).into_owned().collect();
        fake.promql
            .lock()
            .push(form.get("query").cloned().unwrap_or_default());
        if *fake.refuse_promql.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "status": "error", "errorType": "bad_data", "error": "the query does not apply to this metric" }),
            );
        }
        let result: Vec<Value> = CODES
            .iter()
            .enumerate()
            .map(|(at, code)| json!({
                "metric": { "project_id": PROJECT, "instance_id": "4567", "zone": "europe-west1-b", "code": code },
                "value": [1797587700, format!("{}", 100 - at)]
            }))
            .collect();
        return json_response(
            StatusCode::OK,
            json!({ "status": "success", "data": { "resultType": "vector", "result": result } }),
        );
    }
    if path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({ "access_token": "monitoring-token", "token_type": "Bearer", "expires_in": 3600 }),
        );
    }
    if path != format!("/gcp-monitoring/projects/{PROJECT}/timeSeries") {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": { "message": "not found" } }),
        );
    }
    let query: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let metric_type = metric_type_of(query.get("filter").map(String::as_str).unwrap_or_default());
    fake.queries.lock().push(query.clone());
    let start = query.get("interval.startTime").cloned().unwrap_or_default();
    fake.asked.lock().push(Asked {
        metric_type: metric_type.clone(),
        start: start.clone(),
    });
    fake.filters
        .lock()
        .push(query.get("filter").cloned().unwrap_or_default());
    // A minute into the window.
    let at = DateTime::parse_from_rfc3339(&start)
        .map(|at| (at + Duration::minutes(1)).to_rfc3339_opts(SecondsFormat::Secs, true))
        .unwrap_or_default();
    let vm = json!({
        "type": "gce_instance",
        "labels": { "project_id": PROJECT, "instance_id": "4567", "zone": "europe-west1-b" }
    });
    let series = |metric_labels: Value, value: Value| {
        json!({ "timeSeries": [{
            "metric": { "type": metric_type, "labels": metric_labels },
            "resource": vm,
            "metadata": { "systemLabels": { "name": "web-1" } },
            "points": [{ "interval": { "startTime": at, "endTime": at }, "value": value }]
        }]})
    };
    match metric_type.as_str() {
        CPU => json_response(
            StatusCode::OK,
            series(
                json!({ "instance_name": "web-1" }),
                json!({ "doubleValue": 0.42 }),
            ),
        ),
        RECEIVED => json_response(
            StatusCode::OK,
            series(
                json!({ "loadbalanced": "false" }),
                json!({ "doubleValue": 1250.0 }),
            ),
        ),
        AGENT_MEMORY => json_response(
            StatusCode::OK,
            series(json!({ "state": "used" }), json!({ "doubleValue": 61.0 })),
        ),
        AGENT_DISK => json_response(
            StatusCode::OK,
            series(
                json!({ "state": "used", "device": "sda1" }),
                json!({ "doubleValue": 37.5 }),
            ),
        ),
        // Split by its code: a series per code of the filter's, else of every code.
        SPLIT => {
            let filter = query.get("filter").cloned().unwrap_or_default();
            let series: Vec<Value> = CODES
                .iter()
                .filter(|code| !filter.contains("metric.labels.code") || filter.contains(&format!("\"{code}\"")))
                .map(|code| json!({
                    "metric": { "type": metric_type, "labels": { "code": code } },
                    "resource": vm,
                    "points": [{ "interval": { "startTime": at, "endTime": at }, "value": { "doubleValue": 2.0 } }]
                }))
                .collect();
            json_response(StatusCode::OK, json!({ "timeSeries": series }))
        }
        UPTIME => json_response(
            StatusCode::OK,
            series(
                json!({ "instance_name": "web-1" }),
                json!({ "doubleValue": 1.0 }),
            ),
        ),
        GUEST_MEMORY => json_response(
            StatusCode::OK,
            series(json!({ "state": "used" }), json!({ "doubleValue": 2048.0 })),
        ),
        // The service account may not read Cloud SQL's metrics.
        SQL_CPU => json_response(
            StatusCode::FORBIDDEN,
            json!({ "error": { "code": 403, "message": "Permission monitoring.timeSeries.list denied", "status": "PERMISSION_DENIED" } }),
        ),
        _ => json_response(StatusCode::OK, json!({})),
    }
}

#[derive(Debug, Default)]
struct RecordingIngest {
    imported: Mutex<Vec<Value>>,
}

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(&self, _: Uuid, _: &str, payload: &Value) -> Result<usize, String> {
        self.imported.lock().push(payload.clone());
        Ok(1)
    }

    async fn import_logs(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(0)
    }

    async fn admit(&self, _: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

/// A service account key Google would accept: a real RSA key, in the JSON Google Cloud gives.
fn service_account_json() -> Result<String, AnyError> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        body.as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(json!({
        "type": "service_account",
        "project_id": PROJECT,
        "client_email": format!("reader@{PROJECT}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn time(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

struct World {
    pool: PgPool,
    fake: Arc<FakeGoogle>,
    ingest: Arc<RecordingIngest>,
    reading: CloudReading,
    project_id: Uuid,
    connection_id: Uuid,
}

async fn world(pool: PgPool, now: DateTime<Utc>) -> Result<World, AnyError> {
    let fake = Arc::new(FakeGoogle::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Reads', $2)"#,
    )
    .bind(project_id)
    .bind(format!("reads-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let ingest = Arc::new(RecordingIngest::default());
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_telemetry_importer(Arc::clone(&ingest) as Arc<dyn TelemetryImporter>);
    let reading = CloudReading {
        deps,
        clouds: Ok(Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "unused".to_string(),
                secret_access_key: "unused".to_string(),
                session_token: None,
            },
        )?),
        base_url: "https://oneuptime.example.com".to_string(),
    };
    let connection_id = Uuid::new_v4();
    // Its costs were read an hour ago: this read is about its resources.
    let state = json!({ "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)), "costsVersion": 4 });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Shop on Google Cloud', 'gcp', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({}))
    .bind(ou_crypto::encrypt(
        &json!({ "serviceAccountJson": service_account_json()? }).to_string(),
        SECRET,
    ))
    .bind(state)
    .execute(&pool)
    .await?;
    Ok(World {
        pool,
        fake,
        ingest,
        reading,
        project_id,
        connection_id,
    })
}

/// What a read wrote on its connection.
struct Pulled {
    last_error: Option<String>,
    summary: Value,
    state: Value,
}

impl World {
    async fn read(&self, now: DateTime<Utc>) -> Result<Pulled, AnyError> {
        let ran = read_single_cloud_connection(
            &self.pool,
            self.connection_id,
            SECRET,
            None,
            Some(&self.reading),
            now,
        )
        .await?;
        assert!(ran, "the connection is read");
        let row = sqlx::query(
            r#"SELECT "lastError", "lastPullResult", "pullState" FROM "CloudConnection"
               WHERE "_id" = $1"#,
        )
        .bind(self.connection_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(Pulled {
            last_error: row.try_get("lastError")?,
            summary: row
                .try_get::<Option<Value>, _>("lastPullResult")?
                .unwrap_or(Value::Null),
            state: row
                .try_get::<Option<Value>, _>("pullState")?
                .unwrap_or(Value::Null),
        })
    }

    /// The metric types asked so far, and forgets them.
    fn take_asked(&self) -> Vec<Asked> {
        std::mem::take(&mut *self.fake.asked.lock())
    }
}

/// The points of a metric the read handed the ingest, with the resource type they are of.
fn points_of(payloads: &[Value], metric: &str) -> Vec<(String, f64)> {
    let mut points = Vec::new();
    for payload in payloads {
        for resource in payload["resourceMetrics"].as_array().into_iter().flatten() {
            let resource_type = resource["resource"]["attributes"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|attribute| attribute["key"] == "gcp.resource_type")
                .and_then(|attribute| attribute["value"]["stringValue"].as_str())
                .unwrap_or_default()
                .to_string();
            for scope in resource["scopeMetrics"].as_array().into_iter().flatten() {
                for entry in scope["metrics"].as_array().into_iter().flatten() {
                    if entry["name"] != metric {
                        continue;
                    }
                    for point in entry["gauge"]["dataPoints"]
                        .as_array()
                        .into_iter()
                        .flatten()
                    {
                        if let Some(value) = point["asDouble"].as_f64() {
                            points.push((resource_type.clone(), value));
                        }
                    }
                }
            }
        }
    }
    points
}

#[tokio::test]
async fn a_projects_resources_and_key_metrics_are_read_from_cloud_monitoring() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert_eq!(pulled.summary["status"], "success", "{}", pulled.summary);
    assert_eq!(pulled.summary["accounts"], json!([PROJECT]));

    // Three passes: every type's first metric; then the VM's others and the Ops Agent's first;
    // then the agent's others. Each metric once.
    let asked = w.take_asked();
    let types: Vec<&str> = asked.iter().map(|call| call.metric_type.as_str()).collect();
    let position = |metric: &str| types.iter().position(|asked| *asked == metric);
    for metric in [CPU, RECEIVED, AGENT_MEMORY, AGENT_DISK, SQL_CPU] {
        assert_eq!(
            types.iter().filter(|asked| **asked == metric).count(),
            1,
            "{metric}: {types:?}"
        );
    }
    assert!(position(CPU) < position(RECEIVED), "{types:?}");
    assert!(position(RECEIVED) < position(AGENT_DISK), "{types:?}");
    assert!(position(AGENT_MEMORY) < position(AGENT_DISK), "{types:?}");
    // Every call of the read asks one window.
    assert!(
        asked.iter().all(|call| call.start == asked[0].start),
        "{asked:?}"
    );

    // The VM, kept under its project with its name.
    let row = sqlx::query(
        r#"SELECT "name", "cloudAccountId", "cloudRegion", "cloudResourceType"
           FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "cloudResourceKind" = 'resource'"#,
    )
    .bind(w.project_id)
    .bind(w.connection_id)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(row.len(), 1);
    let vm = &row[0];
    assert_eq!(vm.try_get::<String, _>("name")?, "web-1");
    assert_eq!(
        vm.try_get::<Option<String>, _>("cloudAccountId")?
            .as_deref(),
        Some(PROJECT)
    );
    assert_eq!(
        vm.try_get::<Option<String>, _>("cloudResourceType")?
            .as_deref(),
        Some("gce_instance")
    );

    // Its metrics, as the receiver writes them, under the names they are stored by.
    let payloads = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&payloads, CPU),
        vec![("gce_instance".to_string(), 0.42)]
    );
    assert_eq!(
        points_of(&payloads, AGENT_DISK),
        vec![("gce_instance".to_string(), 37.5)]
    );

    // The refused metric is a warning; the others are read.
    let warnings = pulled.summary["warnings"].to_string();
    assert!(
        warnings.contains("Could not read 1 metrics this time: ")
            && warnings.contains("Permission monitoring.timeSeries.list denied"),
        "{warnings}"
    );

    // What the read keeps: the window it read to, the types the project has, its agent.
    let state = &pulled.state;
    assert!(state["cursors"]["60"].is_string(), "{state}");
    assert_eq!(state["accounts"], json!([PROJECT]));
    assert_eq!(
        state["gcpResourceTypesSeen"][PROJECT]["gce_instance"],
        json!(iso(now)),
        "{state}"
    );
    assert_eq!(
        state["gcpOpsAgentSeen"][PROJECT],
        json!(iso(now)),
        "{state}"
    );
    assert_eq!(
        state["gcpOpsAgentAskedAt"][PROJECT],
        json!(iso(now)),
        "{state}"
    );
    Ok(())
}

#[tokio::test]
async fn the_next_read_asks_what_the_project_has_in_one_pass_from_where_the_last_stopped(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let first = w.read(now).await?;
    assert_eq!(first.last_error, None, "{}", first.summary);
    let asked_first = w.take_asked();
    let cursor = first.state["cursors"]["60"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    let later = now + Duration::minutes(5);
    let second = w.read(later).await?;
    assert_eq!(second.last_error, None, "{}", second.summary);
    let asked = w.take_asked();
    // One pass: what the first read asked, each once, the VM's and the agent's included.
    let mut types: Vec<String> = asked.iter().map(|call| call.metric_type.clone()).collect();
    let mut first_types: Vec<String> = asked_first
        .iter()
        .map(|call| call.metric_type.clone())
        .collect();
    types.sort();
    first_types.sort();
    assert_eq!(types, first_types);
    // From where the last read stopped.
    assert!(!cursor.is_empty());
    assert!(
        asked
            .iter()
            .all(|call| DateTime::parse_from_rfc3339(&call.start)
                .ok()
                .map(|start| start.with_timezone(&Utc))
                == DateTime::parse_from_rfc3339(&cursor)
                    .ok()
                    .map(|at| at.with_timezone(&Utc))),
        "{asked:?} {cursor}"
    );
    // The VM is still the one resource.
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "cloudResourceKind" = 'resource'"#,
    )
    .bind(w.project_id)
    .bind(w.connection_id)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}

/// The points of a stored metric in the exports.
fn added_points(payloads: &[Value], metric: &str) -> Vec<f64> {
    payloads
        .iter()
        .flat_map(|payload| {
            payload["resourceMetrics"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .flat_map(|resource| {
            resource["scopeMetrics"][0]["metrics"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter(|entry| entry["name"] == metric)
        .flat_map(|entry| {
            entry["gauge"]["dataPoints"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|point| point["asDouble"].as_f64())
        .collect()
}

#[tokio::test]
async fn metrics_added_for_the_vms_type_and_for_one_vm_are_asked_narrowed_to_them() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    sqlx::query(r#"UPDATE "CloudConnection" SET "addedMetrics" = $2 WHERE "_id" = $1"#)
        .bind(w.connection_id)
        .bind(json!({ "metrics": [
            { "key": "type|gce_instance|||compute.googleapis.com/instance/uptime",
              "provider": "gcp", "scope": "type", "resourceType": "gce_instance",
              "name": UPTIME, "aggregation": "ALIGN_RATE", "unit": "s",
              "addedAt": "2026-12-18T09:00:00.000Z" },
            { "key": "resource|gce_instance|c1|||compute.googleapis.com/guest/memory/bytes_used",
              "provider": "gcp", "scope": "resource", "resourceType": "gce_instance",
              "cloudResourceId": "c1d2e3f4-0000-4000-8000-000000000001", "accountId": PROJECT,
              "resourceLabels": { "project_id": PROJECT, "instance_id": "4567", "zone": "europe-west1-b" },
              "name": GUEST_MEMORY, "aggregation": "ALIGN_MEAN", "unit": "By",
              "addedAt": "2026-12-18T09:00:00.000Z" }
        ]}))
        .execute(&w.pool)
        .await?;

    // The VM's own is asked of it alone, by its own labels.
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let filters = w.fake.filters.lock().clone();
    assert!(
        filters.contains(&format!(
            "metric.type=\"{GUEST_MEMORY}\" AND resource.type=\"gce_instance\" AND resource.labels.instance_id=\"4567\" AND resource.labels.project_id=\"{PROJECT}\" AND resource.labels.zone=\"europe-west1-b\""
        )),
        "{filters:?}"
    );
    // The type's: only once the project has VMs, which this first read found.
    assert!(
        !filters.iter().any(|filter| filter.contains(UPTIME)),
        "{filters:?}"
    );
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(added_points(&imported, GUEST_MEMORY), vec![2048.0]);

    let asked = w.fake.filters.lock().len();
    let pulled = w.read(now + Duration::minutes(15)).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let filters = w.fake.filters.lock().clone();
    assert!(
        filters[asked..].contains(&format!(
            "metric.type=\"{UPTIME}\" AND resource.type=\"gce_instance\""
        )),
        "{filters:?}"
    );
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(added_points(&imported, UPTIME), vec![1.0]);
    Ok(())
}

/// A type's addition of the requests, split by their code.
async fn add_split(w: &World) -> TestResult {
    sqlx::query(r#"UPDATE "CloudConnection" SET "addedMetrics" = $2 WHERE "_id" = $1"#)
        .bind(w.connection_id)
        .bind(json!({ "metrics": [
            { "key": "type|gce_instance|||custom.googleapis.com/requests",
              "provider": "gcp", "scope": "type", "resourceType": "gce_instance",
              "name": SPLIT, "aggregation": "ALIGN_MEAN", "unit": "1", "splitBy": "code",
              "resourceLabelKeys": ["project_id", "instance_id", "zone"],
              "addedAt": "2026-12-18T09:00:00.000Z" }
        ]}))
        .execute(&w.pool)
        .await?;
    Ok(())
}

/// The codes the read wrote a series of.
fn codes_written(payloads: &[Value]) -> Vec<String> {
    let mut codes: Vec<String> = payloads
        .iter()
        .flat_map(|payload| {
            payload["resourceMetrics"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .flat_map(|resource| {
            resource["scopeMetrics"][0]["metrics"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter(|entry| entry["name"] == SPLIT)
        .flat_map(|entry| {
            entry["gauge"]["dataPoints"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|point| {
            point["attributes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .find(|attribute| attribute["key"] == "code")
                .and_then(|attribute| {
                    attribute["value"]["stringValue"]
                        .as_str()
                        .map(str::to_string)
                })
        })
        .collect();
    codes.sort();
    codes
}

#[tokio::test]
async fn a_split_addition_is_read_for_each_vms_busiest_values_learned_by_promql() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    add_split(&w).await?;
    // The first read finds the VM; the split is the type's, asked once the project has VMs.
    w.read(now).await?;
    assert!(w.fake.promql.lock().is_empty());

    let second = now + Duration::minutes(15);
    let pulled = w.read(second).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let promql = w.fake.promql.lock().clone();
    assert_eq!(
        promql,
        vec![format!(
            "topk by (instance_id, project_id, zone) (10, avg by (instance_id, project_id, zone, code) (avg_over_time({{__name__=\"{SPLIT}\", monitored_resource=\"gce_instance\", project_id=\"{PROJECT}\"}}[3600s])))"
        )]
    );
    // Read for its ten busiest codes alone, its other labels added up.
    let reads: Vec<HashMap<String, String>> = w
        .fake
        .queries
        .lock()
        .iter()
        .filter(|query| {
            query
                .get("filter")
                .is_some_and(|filter| filter.contains(SPLIT))
        })
        .cloned()
        .collect();
    assert_eq!(reads.len(), 1, "{reads:?}");
    let filter = reads[0].get("filter").cloned().unwrap_or_default();
    assert!(
        filter.contains("metric.labels.code=one_of(\"200\",\"201\",\"202\",\"203\",\"204\",\"205\",\"206\",\"207\",\"208\",\"209\")"),
        "{filter}"
    );
    assert_eq!(
        reads[0]
            .get("aggregation.crossSeriesReducer")
            .map(String::as_str),
        Some("REDUCE_MEAN")
    );
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(codes_written(&imported).len(), 10);
    assert!(!codes_written(&imported).contains(&"211".to_string()));
    let learned = pulled.state["gcpSplitValues"]
        .as_object()
        .and_then(|values| values.values().next().cloned())
        .unwrap_or(Value::Null);
    assert_eq!(learned["via"], "promql", "{}", pulled.state);
    assert_eq!(
        learned["capped"][0]["values"].as_array().map(Vec::len),
        Some(10)
    );

    // Within the hour, what was learned is read again, with no learning of its own.
    w.read(second + Duration::minutes(15)).await?;
    assert_eq!(w.fake.promql.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_split_promql_cannot_rank_is_learned_from_the_hours_list_said_and_remembered(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    add_split(&w).await?;
    *w.fake.refuse_promql.lock() = true;
    w.read(now).await?;
    let pulled = w.read(now + Duration::minutes(15)).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let warnings = pulled.summary["warnings"].to_string();
    assert!(
        warnings.contains(&format!(
            "Cloud Monitoring could not rank the values of {SPLIT} by code with PromQL, so its busiest values were learned from all of them this hour."
        )),
        "{warnings}"
    );
    // The hour's list, aligned to one point, and remembered: the next learning goes to it.
    assert!(w.fake.queries.lock().iter().any(|query| {
        query
            .get("filter")
            .is_some_and(|filter| filter.contains(SPLIT))
            && query.get("aggregation.alignmentPeriod").map(String::as_str) == Some("3600s")
    }));
    let unranked = pulled.state["gcpSplitUnranked"]
        .as_object()
        .and_then(|entries| entries.values().next().cloned())
        .unwrap_or(Value::Null);
    assert_eq!(unranked["metricType"], SPLIT, "{}", pulled.state);
    assert_eq!(unranked["valuesPerResource"], 12, "{}", pulled.state);
    let learned = pulled.state["gcpSplitValues"]
        .as_object()
        .and_then(|values| values.values().next().cloned())
        .unwrap_or(Value::Null);
    assert_eq!(learned["via"], "list");
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(codes_written(&imported).len(), 10);
    Ok(())
}

/// The publish operations Google deprecates (`PUBSUB_PUBLISH_OPERATIONS_METRIC`).
const PUBLISH_OPERATIONS: &str = "pubsub.googleapis.com/topic/send_message_operation_count";

/// A Metrics monitor of the project whose one query reads `metric_name` of what `attributes`
/// match, split by `group_by`.
async fn add_metrics_monitor(
    w: &World,
    metric_name: &str,
    attributes: Value,
    group_by: Value,
) -> TestResult {
    let status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#10b981', 1, TRUE) RETURNING _id"#,
    )
    .bind(w.project_id)
    .fetch_one(&w.pool)
    .await?;
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "metricMonitor": {
                        "metricViewConfig": {
                            "queryConfigs": [{
                                "metricAliasData": { "metricVariable": "a" },
                                "metricQueryData": {
                                    "filterData": {
                                        "metricName": metric_name,
                                        "attributes": attributes,
                                        "aggegationType": "Sum",
                                    },
                                    "groupByAttributeKeys": group_by,
                                },
                            }],
                            "formulaConfigs": [],
                        },
                    },
                    "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } },
                },
            }],
        },
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES (1, $1, 'Orders published', $2, 'Metrics', $3, $4)"#,
    )
    .bind(w.project_id)
    .bind(format!("orders-{}", Uuid::new_v4().simple()))
    .bind(status_id)
    .bind(steps)
    .execute(&w.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_monitor_still_on_pub_sub_s_publish_operations_keeps_them_read_of_its_topic() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    // Split by its response code, which what replaces it has not: the move leaves it as it
    // is, so the read keeps reading it, of the topic it names alone.
    add_metrics_monitor(
        &w,
        PUBLISH_OPERATIONS,
        json!({
            "resource.gcp.resource_type": "pubsub_topic",
            "resource.project_id": PROJECT,
            "resource.topic_id": "orders",
        }),
        json!(["metric.response_code"]),
    )
    .await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let filters = w.fake.filters.lock().clone();
    let asked: Vec<&String> = filters
        .iter()
        .filter(|filter| filter.contains(PUBLISH_OPERATIONS))
        .collect();
    assert_eq!(asked.len(), 1, "{filters:?}");
    assert_eq!(
        asked[0],
        &format!(
            "metric.type=\"{PUBLISH_OPERATIONS}\" AND resource.type=\"pubsub_topic\" AND resource.labels.project_id=\"{PROJECT}\" AND resource.labels.topic_id=\"orders\""
        )
    );
    let rate = w
        .fake
        .queries
        .lock()
        .iter()
        .find(|query| {
            query
                .get("filter")
                .is_some_and(|filter| filter.contains(PUBLISH_OPERATIONS))
        })
        .and_then(|query| query.get("aggregation.perSeriesAligner").cloned());
    assert_eq!(rate.as_deref(), Some("ALIGN_RATE"));
    Ok(())
}

#[tokio::test]
async fn a_monitor_on_a_metric_nobody_deprecates_reads_nothing_more() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    add_metrics_monitor(
        &w,
        "pubsub.googleapis.com/topic/message_sizes_count",
        json!({ "resource.project_id": PROJECT, "resource.topic_id": "orders" }),
        json!([]),
    )
    .await?;
    w.read(now).await?;
    // The topics' key metrics are read as ever; the publish operations are not.
    let filters = w.fake.filters.lock().clone();
    assert!(
        !filters
            .iter()
            .any(|filter| filter.contains(PUBLISH_OPERATIONS)),
        "{filters:?}"
    );
    Ok(())
}
