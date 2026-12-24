//! Live PostgreSQL tests of a Google Cloud connection's inventory (`CloudConnection:Read`,
//! #14927), against a fake Google - its token endpoint, Cloud Monitoring, Cloud Asset Inventory
//! and Resource Manager - as Node's `GcpCloudConnector.readInventory`, `GcpInventory.ts` and
//! `CloudConnectionResourceSync.syncInventory` kept them:
//! - every half hour the read lists each project's assets of the inventory's types from Cloud
//!   Asset, page by page, and keeps each as a Cloud Resource linked to the connection with its
//!   labels, properties, relationships and endpoints - a network and a firewall rule, which
//!   publish no metrics, too;
//! - what takes more than one asset to say is drawn: the firewall rule guarding a VM, a topic's
//!   subscription, the URL map a forwarding rule sends to - which takes the rule's address;
//! - the project is kept named as Resource Manager names it, listed in full;
//! - a project the service account may not list is a warning that says what to run, and keeps
//!   what it holds; one whose Cloud Asset API is off says the command that turns it on.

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
use ou_domain_core::cloud_reads::gcp_inventory::listed_asset_types;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::discovery::cloud_account_reads::account_reads_of;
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

const SECRET: &str = "cloud-reads-gcp-inventory-test-secret";
const PROJECT: &str = "shop-prod-123";

fn compute(rest: &str) -> String {
    format!("https://www.googleapis.com/compute/v1/projects/{PROJECT}/{rest}")
}

fn full(rest: &str) -> String {
    format!("//compute.googleapis.com/projects/{PROJECT}/{rest}")
}

#[derive(Default)]
struct FakeGoogle {
    /// The asset listings asked, with their queries.
    listings: Mutex<Vec<HashMap<String, Vec<String>>>>,
    /// Cloud Asset refuses the service account.
    refused: Mutex<bool>,
    /// The project's Cloud Asset API is off.
    api_off: Mutex<bool>,
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn asset(name: &str, asset_type: &str, location: &str, data: Value) -> Value {
    json!({ "name": name, "assetType": asset_type, "resource": { "location": location, "data": data } })
}

fn assets() -> Vec<Value> {
    vec![
        asset(
            &full("zones/europe-west1-b/instances/web-1"),
            "compute.googleapis.com/Instance",
            "europe-west1-b",
            json!({
                "id": "4567", "name": "web-1", "zone": compute("zones/europe-west1-b"),
                "status": "RUNNING", "machineType": compute("zones/europe-west1-b/machineTypes/e2-small"),
                "labels": { "env": "prod" }, "tags": { "items": ["web"] },
                "networkInterfaces": [{ "network": compute("global/networks/vpc-1"),
                    "subnetwork": compute("regions/europe-west1/subnetworks/app"), "networkIP": "10.0.0.5" }],
                "metadata": { "items": [{ "key": "startup-script", "value": "export TOKEN=secret" }] },
            }),
        ),
        asset(
            &full("global/networks/vpc-1"),
            "compute.googleapis.com/Network",
            "global",
            json!({ "name": "vpc-1", "autoCreateSubnetworks": false, "mtu": 1460 }),
        ),
        asset(
            &full("global/firewalls/allow-web"),
            "compute.googleapis.com/Firewall",
            "global",
            json!({ "name": "allow-web", "network": compute("global/networks/vpc-1"), "direction": "INGRESS",
                    "priority": 1000, "allowed": [{ "IPProtocol": "tcp", "ports": ["443"] }], "targetTags": ["web"] }),
        ),
        asset(
            &format!("//pubsub.googleapis.com/projects/{PROJECT}/topics/orders"),
            "pubsub.googleapis.com/Topic",
            "",
            json!({ "name": format!("projects/{PROJECT}/topics/orders") }),
        ),
        asset(
            &format!("//pubsub.googleapis.com/projects/{PROJECT}/subscriptions/orders-worker"),
            "pubsub.googleapis.com/Subscription",
            "",
            json!({ "name": format!("projects/{PROJECT}/subscriptions/orders-worker"),
                    "topic": format!("projects/{PROJECT}/topics/orders"), "ackDeadlineSeconds": 30 }),
        ),
        asset(
            &full("global/urlMaps/web-map"),
            "compute.googleapis.com/UrlMap",
            "global",
            json!({ "name": "web-map", "defaultService": compute("global/backendBuckets/static"),
                    "hostRules": [{ "hosts": ["shop.example.com"] }] }),
        ),
        asset(
            &full("global/targetHttpsProxies/web-proxy"),
            "compute.googleapis.com/TargetHttpsProxy",
            "global",
            json!({ "name": "web-proxy", "urlMap": compute("global/urlMaps/web-map") }),
        ),
        asset(
            &full("global/forwardingRules/web-https"),
            "compute.googleapis.com/GlobalForwardingRule",
            "global",
            json!({ "name": "web-https", "IPAddress": "34.120.1.1", "IPProtocol": "TCP",
                    "target": compute("global/targetHttpsProxies/web-proxy") }),
        ),
    ]
}

async fn handle(State(fake): State<Arc<FakeGoogle>>, uri: Uri) -> Response {
    let path = uri.path().to_string();
    if path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({ "access_token": "asset-token", "token_type": "Bearer", "expires_in": 3600 }),
        );
    }
    if path == format!("/gcp-resource-manager/projects/{PROJECT}") {
        return json_response(StatusCode::OK, json!({ "displayName": "Shop production" }));
    }
    if path == format!("/gcp-asset/projects/{PROJECT}/assets") {
        let mut query: HashMap<String, Vec<String>> = HashMap::new();
        for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        {
            query
                .entry(key.into_owned())
                .or_default()
                .push(value.into_owned());
        }
        let second_page = query
            .get("pageToken")
            .is_some_and(|tokens| tokens.iter().any(|token| token == "page-2"));
        fake.listings.lock().push(query);
        if *fake.api_off.lock() {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({ "error": { "code": 403, "message": "Cloud Asset API has not been used in project 123 before or it is disabled.", "status": "PERMISSION_DENIED" } }),
            );
        }
        if *fake.refused.lock() {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({ "error": { "code": 403, "message": "The caller does not have permission", "status": "PERMISSION_DENIED" } }),
            );
        }
        let listed = assets();
        if second_page {
            return json_response(StatusCode::OK, json!({ "assets": listed[4..] }));
        }
        return json_response(
            StatusCode::OK,
            json!({ "assets": listed[..4], "nextPageToken": "page-2" }),
        );
    }
    // Cloud Monitoring reports nothing: the resources are the inventory's.
    if path.starts_with("/gcp-monitoring/") {
        return json_response(StatusCode::OK, json!({}));
    }
    json_response(
        StatusCode::NOT_FOUND,
        json!({ "error": { "message": "not found" } }),
    )
}

#[derive(Debug, Default)]
struct RecordingIngest;

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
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
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Assets', $2)"#,
    )
    .bind(project_id)
    .bind(format!("assets-{}", project_id.simple()))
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
    .with_telemetry_importer(Arc::new(RecordingIngest) as Arc<dyn TelemetryImporter>);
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
    // Its costs and savings were read an hour ago: this read is about its resources.
    let state = json!({ "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)), "costsVersion": 4,
                        "savingsReadAt": iso(now - Duration::hours(1)) });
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

    /// A kept resource's type, name, tags, properties, relationships and endpoints, by its full
    /// resource name.
    async fn kept(
        &self,
        provider_id: &str,
    ) -> Result<(String, String, Value, Value, Value, Value, bool), AnyError> {
        let row = sqlx::query(
            r#"SELECT COALESCE("cloudResourceType", '') AS "type", "name", "cloudTags",
                      "cloudProperties", "cloudRelationships", "cloudEndpoints",
                      COALESCE("isArchived", FALSE) AS "archived"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "providerResourceId" = $3"#,
        )
        .bind(self.project_id)
        .bind(self.connection_id)
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| format!("{provider_id} is not kept"))?;
        let json_of = |column: &str| -> Result<Value, sqlx::Error> {
            Ok(row
                .try_get::<Option<Value>, _>(column)?
                .unwrap_or(Value::Null))
        };
        Ok((
            row.try_get("type")?,
            row.try_get("name")?,
            json_of("cloudTags")?,
            json_of("cloudProperties")?,
            json_of("cloudRelationships")?,
            json_of("cloudEndpoints")?,
            row.try_get("archived")?,
        ))
    }
}

fn has(relationships: &Value, kind: &str, target: &str) -> bool {
    relationships.as_array().is_some_and(|relationships| {
        relationships
            .iter()
            .any(|relationship| relationship["kind"] == kind && relationship["target"] == target)
    })
}

#[tokio::test]
async fn an_inventory_keeps_every_asset_of_the_project_with_what_it_stands_to() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert_eq!(pulled.summary["status"], "success", "{}", pulled.summary);
    assert_eq!(pulled.state["inventoryListedAt"], iso(now));
    assert_eq!(
        pulled.state["accountStates"][PROJECT]["inventoryReadAt"],
        iso(now),
        "{}",
        pulled.state
    );
    // Seven kept: the target proxy only draws the edge between the rule and the URL map.
    assert_eq!(pulled.summary["resourceCount"], 7, "{}", pulled.summary);

    // The listing asked every type the inventory keeps, a page at a time.
    let listings = w.fake.listings.lock().clone();
    assert_eq!(listings.len(), 2);
    assert_eq!(
        listings[0].get("assetTypes").cloned().unwrap_or_default(),
        listed_asset_types()
            .iter()
            .map(|asset_type| asset_type.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(listings[0]["contentType"], vec!["RESOURCE".to_string()]);

    let (resource_type, name, tags, properties, relationships, endpoints, _) = w
        .kept(&full("zones/europe-west1-b/instances/web-1"))
        .await?;
    assert_eq!(resource_type, "gce_instance");
    assert_eq!(name, "web-1");
    assert_eq!(tags, json!({ "env": "prod" }));
    // Its machine type and status, never its metadata.
    assert_eq!(
        properties,
        json!({ "machineType": compute("zones/europe-west1-b/machineTypes/e2-small"), "status": "RUNNING" })
    );
    assert!(has(
        &relationships,
        "runs-in",
        &full("regions/europe-west1/subnetworks/app")
    ));
    assert!(has(
        &relationships,
        "runs-in",
        &full("global/networks/vpc-1")
    ));
    assert!(
        has(
            &relationships,
            "protected-by",
            &full("global/firewalls/allow-web")
        ),
        "{relationships}"
    );
    assert_eq!(endpoints, json!(["10.0.0.5"]));

    let (network_type, ..) = w.kept(&full("global/networks/vpc-1")).await?;
    assert_eq!(network_type, "compute.googleapis.com/Network");
    let (_, _, _, rule, ..) = w.kept(&full("global/firewalls/allow-web")).await?;
    assert_eq!(rule["allowed"], json!(["tcp:443"]));
    let (_, _, _, _, topic, ..) = w
        .kept(&format!(
            "//pubsub.googleapis.com/projects/{PROJECT}/topics/orders"
        ))
        .await?;
    assert!(has(
        &topic,
        "routes-to",
        &format!("//pubsub.googleapis.com/projects/{PROJECT}/subscriptions/orders-worker")
    ));
    // The forwarding rule sends to the URL map, which takes its address.
    let (_, _, _, _, rule_edges, rule_endpoints, _) =
        w.kept(&full("global/forwardingRules/web-https")).await?;
    assert!(
        has(&rule_edges, "routes-to", &full("global/urlMaps/web-map")),
        "{rule_edges}"
    );
    assert_eq!(rule_endpoints, json!([]));
    let (map_type, _, _, _, _, map_endpoints, _) = w.kept(&full("global/urlMaps/web-map")).await?;
    assert_eq!(map_type, "https_lb_rule");
    assert_eq!(map_endpoints, json!(["shop.example.com", "34.120.1.1"]));

    // The project is named as Resource Manager names it, and listed in full.
    let account = sqlx::query(
        r#"SELECT "providerAccountName", "inventoryListedAt" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "accountId" = $2"#,
    )
    .bind(w.project_id)
    .bind(PROJECT)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(
        account
            .try_get::<Option<String>, _>("providerAccountName")?
            .as_deref(),
        Some("Shop production")
    );
    assert_eq!(
        account.try_get::<Option<DateTime<Utc>>, _>("inventoryListedAt")?,
        Some(now)
    );
    Ok(())
}

#[tokio::test]
async fn a_project_that_may_not_be_listed_says_what_to_run_and_keeps_what_it_holds() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.read(now).await?;
    *w.fake.refused.lock() = true;
    let pulled = w.read(now + Duration::minutes(31)).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    let warnings = pulled.summary["warnings"].to_string();
    assert!(
        warnings.contains(&format!(
            "The service account may not list the resources of {PROJECT}. Run the setup command again: it gives it the Cloud Asset Viewer role."
        )),
        "{warnings}"
    );
    // Nothing listed in full: nothing is gone.
    let (_, _, _, _, _, _, archived) = w.kept(&full("global/networks/vpc-1")).await?;
    assert!(!archived);
    // Nor for the clean-up (#18849): the project's metrics are read, and its listing is the last
    // one it answered.
    let told = account_reads_of(pulled.state.as_object().ok_or("no read state")?);
    let told = told.get(PROJECT).ok_or("nothing is known of the project")?;
    assert_eq!(told.listed_at, Some(now));
    assert_eq!(told.read_since, Some(now));
    assert_eq!(told.read_at, Some(now + Duration::minutes(31)));

    *w.fake.refused.lock() = false;
    *w.fake.api_off.lock() = true;
    let pulled = w.read(now + Duration::minutes(62)).await?;
    assert!(pulled.summary["warnings"]
        .to_string()
        .contains("Turn it on for the project: gcloud services enable cloudasset.googleapis.com"));
    Ok(())
}
