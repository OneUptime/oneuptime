//! Live PostgreSQL tests of a cloud connection's read of Google Cloud (`CloudConnection:Read`,
//! #14927), against a fake Google - its token endpoint and Cloud Monitoring - as Node's
//! `GcpCloudConnector.read` reads a project:
//! - every resource type's first key metric is asked of the project; a type it reports has
//!   its other metrics asked in a pass of its own, and a VM's Ops Agent its own metrics in
//!   the next;
//! - the resources the series are about are kept, under the project, and their metrics
//!   reach the metrics ingest as the receiver writes them;
//! - a metric Google refuses is a warning, and the others are read;
//! - the next read asks the types the project has in one pass, from where the last stopped.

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

/// A call Cloud Monitoring was asked: the metric type of its filter, and its start.
#[derive(Debug, Clone, PartialEq)]
struct Asked {
    metric_type: String,
    start: String,
}

#[derive(Default)]
struct FakeGoogle {
    asked: Mutex<Vec<Asked>>,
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

async fn handle(State(fake): State<Arc<FakeGoogle>>, uri: Uri) -> Response {
    let path = uri.path().to_string();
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
    let start = query.get("interval.startTime").cloned().unwrap_or_default();
    fake.asked.lock().push(Asked {
        metric_type: metric_type.clone(),
        start: start.clone(),
    });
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
    let state = json!({ "costsReadAt": iso(now - Duration::hours(1)), "costsVersion": 4 });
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
