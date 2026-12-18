//! Live PostgreSQL tests of a cloud connection's read of its Azure subscriptions
//! (`CloudConnection:Read`, #14927), against a fake Microsoft Entra ID and Resource Manager, as
//! Node's `AzureCloudConnector.read` and `CloudConnectionPullRunner` read them:
//! - the read lists the subscriptions the app may read and their resources, and keeps each
//!   resource of a type OneUptime reads metrics of as a Cloud Resource linked to the connection:
//!   not a network security group, which the inventory lists alone, nor an alert rule, a type
//!   the catalog does not know;
//! - within the hour the next read lists nothing and keeps the resources it holds seen; past it,
//!   a resource no longer listed in a subscription listed in full is archived;
//! - a refused credential fails the read.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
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
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-reads-azure-test-secret";
const SUBSCRIPTION: &str = "11111111-2222-3333-4444-555555555555";
const OFF_SUBSCRIPTION: &str = "99999999-2222-3333-4444-555555555555";
const VM: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01";
const DATABASE: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/data/providers/Microsoft.Sql/servers/sql-01/databases/orders";
const NSG: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Network/networkSecurityGroups/web-nsg";
const ALERT: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Insights/metricAlerts/cpu-high";

#[derive(Default)]
struct FakeAzure {
    /// The paths asked for.
    paths: Mutex<Vec<String>>,
    /// The database is no longer listed.
    database_gone: Mutex<bool>,
    /// Every sign-in is refused.
    refuse: Mutex<bool>,
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

async fn handle(State(fake): State<Arc<FakeAzure>>, uri: Uri, _body: Bytes) -> Response {
    let path = uri.path().to_string();
    fake.paths.lock().push(path.clone());
    if path.starts_with("/azure-login/") {
        if *fake.refuse.lock() {
            return json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "invalid_client", "error_description": "AADSTS7000215: Invalid client secret provided." }),
            );
        }
        return json_response(
            StatusCode::OK,
            json!({ "access_token": "arm-token", "expires_in": 3600 }),
        );
    }
    if path == "/azure/subscriptions" {
        return json_response(
            StatusCode::OK,
            json!({ "value": [
                { "subscriptionId": SUBSCRIPTION, "displayName": "Production", "state": "Enabled" },
                { "subscriptionId": OFF_SUBSCRIPTION, "displayName": "Old", "state": "Disabled" }
            ]}),
        );
    }
    if path == format!("/azure/subscriptions/{SUBSCRIPTION}/resources") {
        let mut value = vec![
            json!({ "id": VM, "name": "web-01", "type": "Microsoft.Compute/virtualMachines", "location": "westeurope" }),
            json!({ "id": NSG, "name": "web-nsg", "type": "Microsoft.Network/networkSecurityGroups", "location": "westeurope" }),
            json!({ "id": ALERT, "name": "cpu-high", "type": "Microsoft.Insights/metricAlerts", "location": "global" }),
        ];
        if !*fake.database_gone.lock() {
            value.push(json!({ "id": DATABASE, "name": "sql-01/orders", "type": "Microsoft.Sql/servers/databases", "location": "northeurope" }));
        }
        return json_response(StatusCode::OK, json!({ "value": value }));
    }
    json_response(
        StatusCode::NOT_FOUND,
        json!({ "error": { "code": "NotFound", "message": "Not found." } }),
    )
}

async fn start_fake_azure() -> Result<(Arc<FakeAzure>, String), AnyError> {
    let fake = Arc::new(FakeAzure::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, format!("http://{address}")))
}

/// An ingest that takes everything: an Azure read hands it nothing yet.
#[derive(Debug, Default)]
struct NoIngest;

#[async_trait]
impl TelemetryImporter for NoIngest {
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

struct World {
    pool: PgPool,
    fake: Arc<FakeAzure>,
    reading: CloudReading,
    project_id: Uuid,
    connection_id: Uuid,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn time(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

async fn world(pool: PgPool, now: DateTime<Utc>) -> Result<World, AnyError> {
    let (fake, base) = start_fake_azure().await?;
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
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_telemetry_importer(Arc::new(NoIngest) as Arc<dyn TelemetryImporter>);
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
           VALUES ($1, 1, $2, 'Production Azure', 'azure', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({
        "tenantId": "contoso.onmicrosoft.com",
        "clientId": "22222222-3333-4444-5555-666666666666",
    }))
    .bind(ou_crypto::encrypt(
        &json!({ "clientSecret": "reader-secret" }).to_string(),
        SECRET,
    ))
    .bind(state)
    .execute(&pool)
    .await?;
    Ok(World {
        pool,
        fake,
        reading,
        project_id,
        connection_id,
    })
}

/// What a read wrote on its connection.
#[derive(Debug)]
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

    /// The connection's resources: provider id, name, type, region, subscription, and whether
    /// archived.
    async fn resources(
        &self,
    ) -> Result<Vec<(String, String, String, String, String, bool)>, AnyError> {
        let rows = sqlx::query(
            r#"SELECT COALESCE("providerResourceId", '') AS "id", "name",
                      COALESCE("cloudResourceType", '') AS "type",
                      COALESCE("cloudRegion", '') AS "region",
                      COALESCE("cloudAccountId", '') AS "account",
                      COALESCE("isArchived", FALSE) AS "archived"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "cloudResourceKind" = 'resource'
                 AND "cloudConnectionId" = $2
               ORDER BY "providerResourceId""#,
        )
        .bind(self.project_id)
        .bind(self.connection_id)
        .fetch_all(&self.pool)
        .await?;
        let mut resources = Vec::new();
        for row in rows {
            resources.push((
                row.try_get("id")?,
                row.try_get("name")?,
                row.try_get("type")?,
                row.try_get("region")?,
                row.try_get("account")?,
                row.try_get("archived")?,
            ));
        }
        Ok(resources)
    }

    fn listings(&self) -> usize {
        self.fake
            .paths
            .lock()
            .iter()
            .filter(|path| path.ends_with("/resources"))
            .count()
    }
}

#[tokio::test]
async fn a_read_keeps_the_subscriptions_resources_of_the_types_it_reads() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    assert_eq!(pulled.summary["status"], "success", "{}", pulled.summary);
    assert_eq!(pulled.summary["accounts"], json!([SUBSCRIPTION]));
    assert_eq!(pulled.summary["resourceCount"], 2, "{}", pulled.summary);
    assert_eq!(pulled.state["accounts"], json!([SUBSCRIPTION]));
    assert!(pulled.state["inventoryAt"].is_string(), "{}", pulled.state);
    let resources = w.resources().await?;
    assert_eq!(
        resources,
        vec![
            (
                DATABASE.to_string(),
                "sql-01/orders".to_string(),
                "Microsoft.Sql/servers/databases".to_string(),
                "northeurope".to_string(),
                SUBSCRIPTION.to_string(),
                false,
            ),
            (
                VM.to_string(),
                "web-01".to_string(),
                "Microsoft.Compute/virtualMachines".to_string(),
                "westeurope".to_string(),
                SUBSCRIPTION.to_string(),
                false,
            ),
        ]
    );
    // The disabled subscription is not read.
    assert!(!w
        .fake
        .paths
        .lock()
        .iter()
        .any(|path| path.contains(OFF_SUBSCRIPTION)));
    Ok(())
}

#[tokio::test]
async fn resources_are_listed_hourly_and_one_gone_is_archived() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.read(now).await?;
    assert_eq!(w.listings(), 1);

    // Within the hour: nothing is listed, and what the connection holds stays.
    *w.fake.database_gone.lock() = true;
    let pulled = w.read(now + Duration::minutes(15)).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    assert_eq!(w.listings(), 1);
    assert!(w.resources().await?.iter().all(|resource| !resource.5));

    // Past it, the subscription is listed again in full: the database is gone.
    let pulled = w.read(now + Duration::minutes(75)).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    assert_eq!(w.listings(), 2);
    let archived: Vec<(String, bool)> = w
        .resources()
        .await?
        .into_iter()
        .map(|resource| (resource.0, resource.5))
        .collect();
    assert_eq!(
        archived,
        vec![(DATABASE.to_string(), true), (VM.to_string(), false)]
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_credential_fails_the_read() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.refuse.lock() = true;
    let pulled = w.read(now).await?;
    assert!(
        pulled
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("did not sign the app in")),
        "{:?}",
        pulled.last_error
    );
    assert!(w.resources().await?.is_empty());
    Ok(())
}
