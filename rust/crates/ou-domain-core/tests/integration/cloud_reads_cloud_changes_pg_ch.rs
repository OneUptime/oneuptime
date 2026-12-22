//! Live PostgreSQL + ClickHouse tests of what an Azure and a Google Cloud connection's read keeps
//! of what changed in their accounts (Node's `CloudConnectionLanes.runChanges`,
//! `AzureCloudConnector.readActivity`, `GcpCloudConnector.readChanges`): the Activity Log, the
//! audit log and Service Health, each change one `ChangeEventV1` row, written once.
//!
//! A fake Azure and a fake Google Cloud answer over HTTP; each test has a database of its own.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_db_ch::{testing::fresh_clickhouse_tables, ClickHouseClient};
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
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-reads-cloud-changes-test-secret";
const SUBSCRIPTION: &str = "11111111-2222-3333-4444-555555555555";
const PROJECT: &str = "shop-prod";

fn vm() -> String {
    format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-1")
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn time(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

/// What the fakes say, and what they were asked.
#[derive(Default)]
struct FakeClouds {
    at: Mutex<Option<DateTime<Utc>>>,
    /// Each Activity Log asked: its query string.
    activity: Mutex<Vec<String>>,
    /// Each `entries:list` asked: its body.
    audit: Mutex<Vec<Value>>,
    /// Each Service Health listing asked: its query string.
    health: Mutex<Vec<String>>,
    /// The app may not read the Activity Log.
    activity_refused: Mutex<bool>,
}

async fn handle(State(fake): State<Arc<FakeClouds>>, uri: Uri, body: Bytes) -> Response {
    let path = uri.path().to_string();
    let query = uri.query().unwrap_or_default().to_string();
    let at = fake.at.lock().unwrap_or_default();
    if path.starts_with("/azure-login/") {
        return json_response(
            StatusCode::OK,
            json!({ "access_token": "arm-token", "expires_in": 3600 }),
        );
    }
    if path
        == format!(
            "/azure/subscriptions/{SUBSCRIPTION}/providers/Microsoft.Insights/eventtypes/management/values"
        )
    {
        fake.activity.lock().push(query);
        if *fake.activity_refused.lock() {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({ "error": { "code": "AuthorizationFailed", "message": "The client does not have authorization to perform action 'Microsoft.Insights/eventtypes/values/read'." } }),
            );
        }
        let event = |id: &str, minutes: i64, extra: Value| {
            let mut event = json!({
                "eventDataId": id,
                "eventTimestamp": iso(at - Duration::minutes(minutes)),
                "resourceId": vm(),
                "caller": "bob@example.com",
            });
            if let (Some(event), Some(extra)) = (event.as_object_mut(), extra.as_object()) {
                event.extend(extra.clone());
            }
            event
        };
        return json_response(
            StatusCode::OK,
            json!({ "value": [
                event("a-write", 5, json!({ "category": { "value": "Administrative" },
                    "status": { "value": "Succeeded" },
                    "operationName": { "value": "Microsoft.Compute/virtualMachines/write" } })),
                event("a-started", 4, json!({ "category": { "value": "Administrative" },
                    "status": { "value": "Started" },
                    "operationName": { "value": "Microsoft.Compute/virtualMachines/write" } })),
                event("a-read", 3, json!({ "category": { "value": "Administrative" },
                    "status": { "value": "Succeeded" },
                    "operationName": { "value": "Microsoft.Compute/virtualMachines/read" } })),
                event("a-health", 2, json!({ "category": { "value": "ResourceHealth" },
                    "properties": { "currentHealthStatus": "Unavailable", "previousHealthStatus": "Available",
                                    "cause": "PlatformInitiated", "title": "The virtual machine is unavailable" } })),
            ] }),
        );
    }
    if path == format!("/azure/subscriptions/{SUBSCRIPTION}/resources") {
        return json_response(StatusCode::OK, json!({ "value": [] }));
    }
    if path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({ "access_token": "google-token", "expires_in": 3600 }),
        );
    }
    if path == "/gcp-logging/entries:list" {
        let asked: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        fake.audit.lock().push(asked);
        return json_response(
            StatusCode::OK,
            json!({ "entries": [
                { "insertId": "g-insert", "timestamp": iso(at - Duration::minutes(6)),
                  "protoPayload": { "methodName": "v1.compute.instances.insert", "serviceName": "compute.googleapis.com",
                                    "resourceName": format!("projects/{PROJECT}/zones/us-central1-a/instances/web-1"),
                                    "authenticationInfo": { "principalEmail": "carol@example.com" } },
                  "resource": { "type": "gce_instance", "labels": { "zone": "us-central1-a" } } },
                { "insertId": "g-get", "timestamp": iso(at - Duration::minutes(5)),
                  "protoPayload": { "methodName": "v1.compute.instances.get", "serviceName": "compute.googleapis.com" } },
            ] }),
        );
    }
    if path == format!("/gcp-service-health/projects/{PROJECT}/locations/global/events") {
        fake.health.lock().push(query);
        return json_response(
            StatusCode::OK,
            json!({ "events": [{
                "name": format!("projects/{PROJECT}/locations/global/events/e1"),
                "updateTime": iso(at - Duration::minutes(30)), "state": "ACTIVE", "category": "INCIDENT",
                "title": "Cloud SQL outage", "eventImpacts": [{ "product": { "productName": "Cloud SQL" } }],
            }] }),
        );
    }
    if path.starts_with("/gcp-monitoring/") {
        return json_response(StatusCode::OK, json!({}));
    }
    json_response(
        StatusCode::NOT_FOUND,
        json!({ "error": { "code": "NotFound", "message": "Not found." } }),
    )
}

#[derive(Debug, Default)]
struct RecordingIngest;

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(0)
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

struct World {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    fake: Arc<FakeClouds>,
    reading: CloudReading,
    project_id: Uuid,
    connection_id: Uuid,
}

impl World {
    async fn read(&self, now: DateTime<Utc>) -> Result<Value, AnyError> {
        *self.fake.at.lock() = Some(now);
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
        let last_error: Option<String> = row.try_get("lastError")?;
        assert_eq!(last_error, None);
        Ok(json!({
            "summary": row.try_get::<Option<Value>, _>("lastPullResult")?,
            "state": row.try_get::<Option<Value>, _>("pullState")?,
        }))
    }

    async fn changes(&self) -> Result<Vec<Value>, AnyError> {
        Ok(self
            .clickhouse
            .query_json_rows(&format!(
                "SELECT eventType, title, description, attributes FROM ChangeEventV1 \
                 WHERE projectId = '{}' ORDER BY time ASC, title ASC",
                self.project_id
            ))
            .await?)
    }
}

async fn world(
    pool: PgPool,
    clickhouse: ClickHouseClient,
    provider: &str,
    now: DateTime<Utc>,
) -> Result<World, AnyError> {
    let fake = Arc::new(FakeClouds::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Changes', $2)"#,
    )
    .bind(project_id)
    .bind(format!("changes-{}", project_id.simple()))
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
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_telemetry_importer(Arc::new(RecordingIngest) as Arc<dyn TelemetryImporter>)
    .with_claims(Arc::new(LocalCacheBackend::new(10_000)) as Arc<dyn AtomicCacheBackend>)
    .with_clickhouse(clickhouse.clone());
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
    // Listed just now, its costs and savings read an hour ago: only what changed is due.
    let state = json!({ "inventoryListedAt": iso(now), "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)),
                        "costsVersion": 4, "savingsReadAt": iso(now - Duration::hours(1)) });
    let (name, config, secrets) = if provider == "azure" {
        (
            "Production Azure",
            json!({ "tenantId": "contoso.onmicrosoft.com",
                    "clientId": "22222222-3333-4444-5555-666666666666",
                    "subscriptionIds": SUBSCRIPTION }),
            json!({ "clientSecret": "reader-secret" }),
        )
    } else {
        (
            "Shop on Google Cloud",
            json!({}),
            json!({ "serviceAccountJson": service_account_json()? }),
        )
    };
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, $3, $4, $5, $6, TRUE, $7)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(name)
    .bind(provider)
    .bind(config)
    .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
    .bind(state)
    .execute(&pool)
    .await?;
    Ok(World {
        pool,
        clickhouse,
        fake,
        reading,
        project_id,
        connection_id,
    })
}

fn attribute<'a>(change: &'a Value, key: &str) -> &'a Value {
    &change["attributes"][key]
}

#[tokio::test]
async fn an_azure_subscriptions_activity_log_is_kept_once_its_writes_and_health_each_an_event(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, clickhouse, "azure", now).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled["summary"]["changesRecorded"], 2, "{pulled}");

    // Two hours back to now, its fields chosen, never the events' claims.
    let asked = w.fake.activity.lock().clone();
    assert_eq!(asked.len(), 1, "{asked:?}");
    let query = percent_encoding::percent_decode_str(&asked[0])
        .decode_utf8_lossy()
        .to_string();
    assert!(
        query.contains(&format!(
            "$filter=eventTimestamp ge '{}' and eventTimestamp le '{}'",
            iso(now - Duration::hours(2)),
            iso(now)
        )),
        "{query}"
    );
    assert!(query.contains("api-version=2015-04-01"), "{query}");
    assert!(!query.contains("claims"), "{query}");

    let changes = w.changes().await?;
    assert_eq!(changes.len(), 2, "{changes:#?}");
    let write = &changes[0];
    assert_eq!(
        write["title"],
        format!("Microsoft.Compute/virtualMachines/write on {}", vm())
    );
    assert_eq!(attribute(write, "oneuptime.change.source"), "cloud");
    assert_eq!(attribute(write, "oneuptime.change.status"), "succeeded");
    assert_eq!(attribute(write, "oneuptime.cloud.actor"), "bob@example.com");
    assert_eq!(attribute(write, "cloud.provider"), "azure");
    assert_eq!(attribute(write, "cloud.account.id"), SUBSCRIPTION);
    let health = &changes[1];
    assert_eq!(health["eventType"], "provider-event");
    assert_eq!(
        health["title"],
        "Azure Resource Health: Available → Unavailable"
    );
    assert_eq!(
        health["description"],
        "The virtual machine is unavailable. Azure caused it."
    );
    assert_eq!(
        pulled["state"]["changeCursors"][SUBSCRIPTION],
        iso(now),
        "{pulled}"
    );

    // The next read starts twenty minutes before this one stopped, and writes nothing twice.
    let again = w.read(now + Duration::minutes(5)).await?;
    assert_eq!(again["summary"]["changesRecorded"], 0, "{again}");
    assert_eq!(w.changes().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_app_that_may_not_read_the_activity_log_is_told_what_role_to_give_it() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, clickhouse, "azure", now).await?;
    *w.fake.activity_refused.lock() = true;
    let pulled = w.read(now).await?;
    let warnings = pulled["summary"]["warnings"].to_string();
    assert!(
        warnings.contains(
            "The app may not read a subscription's Activity Log. Give it the Monitoring Reader role on it."
        ),
        "{warnings}"
    );
    assert!(w.changes().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_google_cloud_projects_audit_log_and_service_health_are_kept_once() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, clickhouse, "gcp", now).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled["summary"]["changesRecorded"], 2, "{pulled}");

    // The project's Admin Activity log, oldest first, from two hours back.
    let audit = w.fake.audit.lock().clone();
    assert_eq!(audit.len(), 1);
    assert_eq!(
        audit[0]["resourceNames"],
        json!([format!("projects/{PROJECT}")])
    );
    assert_eq!(audit[0]["orderBy"], "timestamp asc");
    assert_eq!(
        audit[0]["filter"],
        format!(
            "logName=\"projects/{PROJECT}/logs/cloudaudit.googleapis.com%2Factivity\" AND timestamp>=\"{}\" AND timestamp<\"{}\"",
            iso(now - Duration::hours(2)),
            iso(now)
        )
    );

    let changes = w.changes().await?;
    assert_eq!(changes.len(), 2, "{changes:#?}");
    let health = &changes[0];
    assert_eq!(
        health["title"],
        "Google Cloud Service Health: Cloud SQL outage (active)"
    );
    assert_eq!(health["description"], "Affects Cloud SQL.");
    assert_eq!(attribute(health, "oneuptime.change.source"), "cloud-health");
    let insert = &changes[1];
    assert_eq!(
        insert["title"],
        format!(
            "v1.compute.instances.insert on //compute.googleapis.com/projects/{PROJECT}/zones/us-central1-a/instances/web-1"
        )
    );
    assert_eq!(attribute(insert, "cloud.region"), "us-central1");
    assert_eq!(
        attribute(insert, "oneuptime.cloud.actor"),
        "carol@example.com"
    );
    let state = &pulled["state"];
    assert_eq!(
        state["accountStates"][PROJECT]["changesReadAt"],
        iso(now),
        "{state}"
    );
    assert_eq!(state["accountHealthReadAt"][PROJECT], iso(now));

    // Five minutes later: the same entries are not written again, and Service Health waits its
    // quarter hour.
    let again = w.read(now + Duration::minutes(5)).await?;
    assert_eq!(again["summary"]["changesRecorded"], 0, "{again}");
    assert_eq!(w.changes().await?.len(), 2);
    assert_eq!(w.fake.health.lock().len(), 1);
    Ok(())
}
