//! Live PostgreSQL tests of a live read of a Google Cloud project (Node's `CloudLiveRead` and
//! `GcpLiveRead`), against a fake Google - its token endpoint, Cloud Asset Inventory, Cloud
//! Logging and Cloud Monitoring - that records every call: what each read asks of Google, what
//! it answers the model with, and what it refuses before Google is asked anything.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::cloud_live_reads::{
    run, LiveReadDeps, LiveReadRequest, CLOUD_LIVE_READ_LOGS_OFF_MESSAGE,
    CLOUD_LIVE_READ_MAX_DURATION, CLOUD_LIVE_READ_MAX_REQUESTS,
};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_resource_policy::types::AiResourceType;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-live-reads-gcp-test-secret";
const PROJECT: &str = "shop-prod-123";
const SERVICE: &str =
    "//run.googleapis.com/projects/shop-prod-123/locations/us-central1/services/api";

/// One call Google was asked.
#[derive(Debug, Clone)]
struct Asked {
    method: String,
    path: String,
    query: String,
    body: Value,
}

#[derive(Default)]
struct FakeGoogle {
    asked: Mutex<Vec<Asked>>,
    /// Cloud Asset refuses the service account.
    refuse_assets: Mutex<bool>,
    /// What a describe says the resource's description is.
    description: Mutex<String>,
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

async fn handle(
    State(fake): State<Arc<FakeGoogle>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    if path == "/gcp-token" {
        return reply(
            StatusCode::OK,
            json!({"access_token": "live-token", "token_type": "Bearer", "expires_in": 3600}),
        );
    }
    let query = uri.query().unwrap_or_default().to_string();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fake.asked.lock().push(Asked {
        method: method.to_string(),
        path: path.clone(),
        query: query.clone(),
        body: body.clone(),
    });
    if path == format!("/gcp-asset/projects/{PROJECT}:searchAllResources") {
        if *fake.refuse_assets.lock() {
            return reply(
                StatusCode::FORBIDDEN,
                json!({"error": {"code": 403, "message": "The caller does not have permission", "status": "PERMISSION_DENIED"}}),
            );
        }
        return reply(
            StatusCode::OK,
            json!({"results": [{
                "name": SERVICE,
                "assetType": "run.googleapis.com/Service",
                "displayName": "api",
                "state": "ACTIVE",
                "location": "us-central1",
                "description": fake.description.lock().clone(),
                "labels": {"team": "shop", "env": "prod"},
                "createTime": "2026-12-01T10:00:00Z",
                "updateTime": "2026-12-18T09:30:15.250Z",
                "additionalAttributes": {
                    "traffic": [{"revisionName": "api-00007", "percent": 100, "tag": "blue", "container": {"env": [{"name": "TOKEN", "value": "t0k3n"}]}}],
                    "containerEnvironment": "DATABASE_URL=postgres://user:pw@db",
                    "uri": "https://api-abc.run.app",
                    "spec": {"containers": [{"image": "gcr.io/shop/api"}]}
                }
            }]}),
        );
    }
    if path == "/gcp-logging/entries:list" {
        let filter = body["filter"].as_str().unwrap_or_default();
        if filter.contains("cloudaudit.googleapis.com") {
            return reply(
                StatusCode::OK,
                json!({"entries": [{
                    "timestamp": "2026-12-18T09:30:00.120Z",
                    "protoPayload": {
                        "methodName": "google.cloud.run.v2.Services.UpdateService",
                        "authenticationInfo": {"principalEmail": "deployer@shop.iam.gserviceaccount.com"},
                        "resourceName": "projects/shop-prod-123/locations/us-central1/services/api",
                        "status": {"code": 7, "message": "Permission denied on revision"},
                        "request": {"secret": "never-read"}
                    }
                }]}),
            );
        }
        return reply(
            StatusCode::OK,
            json!({"entries": [
                {"timestamp": "2026-12-18T09:59:58.001Z", "severity": "ERROR", "textPayload": "panic: db pool exhausted\n  at main.go:42"},
                {"timestamp": "2026-12-18T09:59:57.500Z", "severity": "DEFAULT", "httpRequest": {"requestMethod": "GET", "requestUrl": "/checkout", "status": 503, "latency": "1.2s"}}
            ]}),
        );
    }
    if path == format!("/gcp-monitoring/projects/{PROJECT}/timeSeries") {
        let series = |metric: &str, location: &str, value: Value| {
            json!({
                "metric": {"type": metric, "labels": {"quota_metric": "run.googleapis.com/requests", "limit_name": "RequestsPerMinute"}},
                "resource": {"type": "consumer_quota", "labels": {"service": "run.googleapis.com", "location": location}},
                "points": [{"value": value}]
            })
        };
        let usage = query.contains("allocation%2Fusage");
        return reply(
            StatusCode::OK,
            if usage {
                json!({"timeSeries": [series("serviceruntime.googleapis.com/quota/allocation/usage", "us-central1", json!({"int64Value": "48"}))]})
            } else {
                json!({"timeSeries": [
                    series("serviceruntime.googleapis.com/quota/limit", "us-central1", json!({"int64Value": "100"})),
                    series("serviceruntime.googleapis.com/quota/limit", "us-central1", json!({"int64Value": "60"})),
                    series("serviceruntime.googleapis.com/quota/limit", "europe-west1", json!({"int64Value": "60"}))
                ]})
            },
        );
    }
    reply(
        StatusCode::NOT_FOUND,
        json!({"error": {"message": "not found"}}),
    )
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
        "private_key_id": "0123456789abcdef0123",
        "client_email": format!("reader@{PROJECT}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

struct World {
    pool: PgPool,
    fake: Arc<FakeGoogle>,
    deps: LiveReadDeps,
    project_id: Uuid,
    account_id: Uuid,
    connection_id: Uuid,
}

async fn world(pool: PgPool) -> Result<World, AnyError> {
    let fake = Arc::new(FakeGoogle::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Live', $2)"#,
    )
    .bind(project_id)
    .bind(format!("live-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let key = service_account_json()?;
    let connection_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Shop on Google Cloud', 'gcp', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({}))
    .bind(ou_crypto::encrypt(
        &json!({"serviceAccountJson": key}).to_string(),
        SECRET,
    ))
    .bind(json!({}))
    .execute(&pool)
    .await?;
    let account_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId",
               "cloudConnectionId", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'Shop', 'gcp', $3, $4, FALSE)"#,
    )
    .bind(account_id)
    .bind(project_id)
    .bind(PROJECT)
    .bind(connection_id)
    .execute(&pool)
    .await?;
    let deps = LiveReadDeps {
        pool: pool.clone(),
        clouds: Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "unused".to_string(),
                secret_access_key: "unused".to_string(),
                session_token: None,
            },
        )?,
        cache: None,
        encryption_secret: SECRET.to_string(),
        previous_encryption_secret: None,
        redact_generic: Arc::new(|text: &str| (text.to_string(), 0)),
        max_requests: CLOUD_LIVE_READ_MAX_REQUESTS,
        max_duration: CLOUD_LIVE_READ_MAX_DURATION,
    };
    Ok(World {
        pool,
        fake,
        deps,
        project_id,
        account_id,
        connection_id,
    })
}

impl World {
    async fn read(&self, command: &str) -> ou_domain_core::cloud_live_reads::LiveReadOutcome {
        run(
            &self.deps,
            &LiveReadRequest {
                project_id: self.project_id,
                resource_type: AiResourceType::GoogleCloudProject,
                cloud_account_id: self.account_id,
                command: command.to_string(),
            },
        )
        .await
    }

    fn asked(&self) -> Vec<Asked> {
        self.fake.asked.lock().clone()
    }
}

#[tokio::test]
async fn a_describe_reads_cloud_assets_record_and_never_a_resources_own_data() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    // A description that carries the connection's own key id: masked before the model reads it.
    *world.fake.description.lock() = "rotated key 0123456789abcdef0123 last week".to_string();
    let outcome = world.read(&format!("cloud describe {SERVICE}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(outcome.display_command, format!("cloud describe {SERVICE}"));
    let text = &outcome.output;
    assert!(
        text.starts_with(&format!("Live from Google Cloud at "))
            && text
                .lines()
                .next()
                .is_some_and(|line| line.ends_with(&format!(
                    "(Cloud Asset searchAllResources): Cloud Run service {SERVICE}"
                ))),
        "{text}"
    );
    for expected in [
        "asset type: run.googleapis.com/Service",
        "state: ACTIVE",
        "location: us-central1",
        "created: 2026-12-01T10:00:00Z",
        "updated: 2026-12-18T09:30:15Z",
        "labels (2):\n- env: prod\n- team: shop",
        "attributes (2):\n- traffic: revisionName=api-00007, percent=100, tag=blue\n- uri: https://api-abc.run.app",
    ] {
        assert!(text.contains(expected), "no {expected:?} in:\n{text}");
    }
    // A container's environment never reaches the answer, nor an object Cloud Asset indexes.
    for never in [
        "t0k3n",
        "DATABASE_URL",
        "postgres://",
        "gcr.io/shop/api",
        "0123456789abcdef0123",
    ] {
        assert!(!text.contains(never), "{never:?} in:\n{text}");
    }
    assert!(
        text.contains("description: rotated key [REDACTED] last week"),
        "{text}"
    );
    assert!(outcome.redaction_count >= 1);
    // Cloud Asset was asked for this name alone, with the fields that carry no resource data.
    let asked = world.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    let query: std::collections::HashMap<String, String> =
        url::form_urlencoded::parse(asked[0].query.as_bytes())
            .into_owned()
            .collect();
    assert_eq!(
        query.get("query").map(String::as_str),
        Some(format!("name=\"{SERVICE}\"").as_str())
    );
    assert_eq!(
        query.get("readMask").map(String::as_str),
        Some("name,assetType,displayName,description,location,labels,networkTags,createTime,updateTime,state,additionalAttributes,parentFullResourceName")
    );

    // A role the service account lacks is named, with the setup command that adds it.
    *world.fake.refuse_assets.lock() = true;
    let refused = world.read(&format!("cloud describe {SERVICE}")).await;
    assert!(!refused.ok);
    assert_eq!(
        refused.error_message.as_deref(),
        Some("Google Cloud refused the read: the account's cloud connection may not call cloudasset.assets.searchAllResources, which this read needs. Run the Google Cloud connection's setup command again: it gives the service account the Monitoring Viewer, Cloud Asset Viewer and Logs Viewer roles OneUptime AI's live reads use. (Google Cloud said: Google Cloud asset search failed with HTTP 403: The caller does not have permission)")
    );
    Ok(())
}

#[tokio::test]
async fn logs_are_read_only_once_ai_may_read_them_and_events_name_only_the_call() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    let command = format!("cloud read-logs {SERVICE} --minutes 15 --limit 10");
    let off = world.read(&command).await;
    assert!(!off.ok);
    assert_eq!(
        off.error_message.as_deref(),
        Some(CLOUD_LIVE_READ_LOGS_OFF_MESSAGE)
    );
    assert!(world.asked().is_empty(), "nothing was asked of Google");

    sqlx::query(r#"UPDATE "CloudAccount" SET "isAiLogReadEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(world.account_id)
        .execute(&world.pool)
        .await?;
    let logs = world.read(&command).await;
    assert!(logs.ok, "{logs:?}");
    let asked = world.asked();
    let request = asked.last().ok_or("no log request")?;
    assert_eq!(request.method, "POST");
    let body = &request.body;
    assert_eq!(
        body["resourceNames"],
        json!([format!("projects/{PROJECT}")])
    );
    assert_eq!(body["orderBy"], "timestamp desc");
    assert_eq!(body["pageSize"], 10);
    let filter = body["filter"].as_str().unwrap_or_default();
    assert!(
        filter.starts_with("resource.type=\"cloud_run_revision\" AND resource.labels.service_name=\"api\" AND resource.labels.location=\"us-central1\" AND timestamp>=\""),
        "{filter}"
    );
    assert!(
        logs.output.contains("lines (2):\n- 2026-12-18T09:59:58.001Z ERROR panic: db pool exhausted ⏎ at main.go:42\n- 2026-12-18T09:59:57.500Z GET /checkout 503 1.2s"),
        "{}",
        logs.output
    );

    let events = world
        .read(&format!("cloud recent-events {SERVICE} --hours 2"))
        .await;
    assert!(events.ok, "{events:?}");
    let filter = world
        .asked()
        .last()
        .map(|asked| {
            asked.body["filter"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .unwrap_or_default();
    assert!(filter.starts_with(&format!("logName=\"projects/{PROJECT}/logs/cloudaudit.googleapis.com%2Factivity\" AND (protoPayload.resourceName=\"projects/shop-prod-123/locations/us-central1/services/api\" OR protoPayload.resourceName:\"projects/shop-prod-123/locations/us-central1/services/api/\" OR protoPayload.resourceName=\"namespaces/shop-prod-123/services/api\") AND timestamp>=")), "{filter}");
    assert!(
        events.output.contains("events (1):\n- 2026-12-18T09:30:00Z google.cloud.run.v2.Services.UpdateService by deployer@shop.iam.gserviceaccount.com, failed: 7 Permission denied on revision"),
        "{}",
        events.output
    );
    assert!(!events.output.contains("never-read"));
    Ok(())
}

#[tokio::test]
async fn quota_usage_reads_the_services_quotas_in_its_region_tightest_limit_first() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    let outcome = world.read(&format!("cloud quota-usage {SERVICE}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert!(
        outcome.output.contains("quotas (1):\n- run.googleapis.com/requests (RequestsPerMinute) in us-central1: 48 of 60 (80%)"),
        "{}",
        outcome.output
    );
    let asked: Vec<String> = world
        .asked()
        .iter()
        .map(|asked| asked.path.clone())
        .collect();
    assert_eq!(asked.len(), 2, "usage and limit: {asked:?}");
    Ok(())
}

#[tokio::test]
async fn what_is_not_the_accounts_or_not_readable_is_refused_before_google_is_asked() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    let elsewhere =
        "//run.googleapis.com/projects/other-project-9/locations/us-central1/services/api";
    let outcome = world.read(&format!("cloud describe {elsewhere}")).await;
    assert_eq!(
        outcome.error_message.as_deref(),
        Some(format!("{elsewhere} is not in \"Shop\" ({PROJECT}): its id names another account (other-project-9) and the account's inventory does not list it, so it is not read through this account's connection.").as_str())
    );
    // A change, or a read the agent makes, is no live read.
    let change = world.read(&format!("cloud whoami")).await;
    assert_eq!(
        change.error_message.as_deref(),
        Some("cloud whoami is not a live read: the reads that run on OneUptime are describe, recent-events, target-health, quota-usage, read-logs.")
    );
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(world.connection_id)
        .execute(&world.pool)
        .await?;
    let off = world.read(&format!("cloud describe {SERVICE}")).await;
    assert_eq!(
        off.error_message.as_deref(),
        Some("The cloud connection that reads \"Shop\" (shop-prod-123) is turned off, so it cannot be read live. Turn the connection on to read it.")
    );
    assert!(world.asked().is_empty(), "{:?}", world.asked());
    Ok(())
}

#[tokio::test]
async fn an_account_is_read_live_at_most_thirty_times_a_minute() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool).await?;
    for _ in 0..30 {
        let outcome = world.read(&format!("cloud describe {SERVICE}")).await;
        assert!(outcome.ok, "{outcome:?}");
    }
    let limited = world.read(&format!("cloud describe {SERVICE}")).await;
    assert_eq!(
        limited.error_message.as_deref(),
        Some("\"Shop\" (shop-prod-123) has been read live 30 times in the last minute, the most OneUptime reads one account. Read it again in a minute, or continue with OneUptime's stored copy (query_cloud_resource).")
    );
    assert_eq!(world.asked().len(), 30);
    Ok(())
}
