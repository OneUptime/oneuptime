//! Live PostgreSQL tests of an Azure connection's inventory (`CloudConnection:Read`, #14927),
//! against a fake Microsoft Entra ID, Resource Manager and Resource Graph, as Node's
//! `CloudConnectionLanes.runInventory`, `AzureCloudConnector.readInventory` and
//! `CloudConnectionResourceSync.syncInventory` kept them:
//! - every half hour the read lists the subscriptions' resources from one Resource Graph query
//!   (and their subnets from another), page by page, and keeps each as a Cloud Resource linked
//!   to the connection with its tags, properties, relationships and endpoints - one that
//!   publishes no metrics (a network security group, a subnet) too;
//! - a resource the read made before the inventory gave it tags takes the label rule its tags
//!   match; the subscription is kept named as Azure names it, listed in full;
//! - a listing that says what the last one said only marks its resources listed; one no longer
//!   listed is archived; one whose subnets could not be listed keeps them;
//! - the read's own hourly listing never archives what the inventory alone keeps;
//! - Resource Graph does not say that it left a subscription out, so nothing of one that the
//!   app may not read is archived, and the connection names it (#18820);
//! - Resource Graph refusing the credential fails the read.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_reads::azure_inventory::{build_inventory_query, build_subnet_query};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_model_hooks::resource_rules::testing::{link, ruled, seed};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::discovery::cloud_account_reads::account_reads_of;
use ou_testkit::or_skip;
use ou_workers::{ExecutorDeps, TelemetryImporter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-reads-azure-inventory-test-secret";
const SUBSCRIPTION: &str = "11111111-2222-3333-4444-555555555555";
/// The subscription that only some of the tests name.
const SECOND: &str = "77777777-2222-3333-4444-555555555555";

fn arm(group: &str, rest: &str) -> String {
    format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/{group}/providers/{rest}")
}

fn second_nsg() -> String {
    format!("/subscriptions/{SECOND}/resourceGroups/data/providers/Microsoft.Network/networkSecurityGroups/data-nsg")
}
fn vm() -> String {
    arm("web", "Microsoft.Compute/virtualMachines/web-01")
}
fn nic() -> String {
    arm("web", "Microsoft.Network/networkInterfaces/web-01-nic")
}
fn pe_nic() -> String {
    arm("data", "Microsoft.Network/networkInterfaces/vault-pe.nic.1")
}
fn nsg() -> String {
    arm("net", "Microsoft.Network/networkSecurityGroups/web-nsg")
}
fn lb() -> String {
    arm("web", "Microsoft.Network/loadBalancers/web-lb")
}
fn vnet() -> String {
    arm("net", "Microsoft.Network/virtualNetworks/vnet-1")
}
fn subnet() -> String {
    format!("{}/subnets/app", vnet())
}
fn site() -> String {
    arm("shop", "Microsoft.Web/sites/checkout")
}

/// What the app finds of the second subscription.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Second {
    /// The connection does not name it.
    #[default]
    NotNamed,
    /// The app may read it, and it has a network security group.
    Readable,
    /// The app may read it, and there is nothing in it.
    Empty,
    /// The app has no role on it.
    NoRole,
}

#[derive(Default)]
struct FakeAzure {
    /// The second subscription.
    second: Mutex<Second>,
    /// The list of the subscriptions the app may read fails.
    subscriptions_fail: Mutex<bool>,
    /// The Resource Graph queries asked, with their bodies.
    graph: Mutex<Vec<Value>>,
    /// The network security group is no longer listed.
    nsg_gone: Mutex<bool>,
    /// The machine's tags are changed.
    retagged: Mutex<bool>,
    /// The subnets' query fails.
    subnets_fail: Mutex<bool>,
    /// Resource Graph fails for now.
    graph_unavailable: Mutex<bool>,
    /// Resource Graph refuses the credential.
    graph_refused: Mutex<bool>,
    /// The paths of the read's own listings of a subscription's resources.
    listings: Mutex<usize>,
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn row(id: &str, resource_type: &str, extra: Value) -> Value {
    let segments: Vec<&str> = id.split('/').collect();
    let mut row = json!({
        "id": id,
        "name": segments.last().copied().unwrap_or_default(),
        "type": resource_type.to_lowercase(),
        "location": "westeurope",
        "resourceGroup": segments.get(4).copied().unwrap_or_default(),
        "subscriptionId": SUBSCRIPTION,
        "tags": {},
    });
    if let (Some(row), Some(extra)) = (row.as_object_mut(), extra.as_object()) {
        row.extend(extra.clone());
    }
    row
}

impl FakeAzure {
    fn main_rows(&self) -> Vec<Value> {
        let tags = if *self.retagged.lock() {
            json!({ "env": "prod", "team": "payments", "tier": "gold" })
        } else {
            json!({ "env": "prod", "team": "payments" })
        };
        let mut rows = vec![
            row(
                &vm(),
                "Microsoft.Compute/virtualMachines",
                json!({ "tags": tags, "vmSize": "Standard_D2s_v3", "powerState": "VM running", "osType": "Linux" }),
            ),
            row(
                &nic(),
                "Microsoft.Network/networkInterfaces",
                json!({
                    "virtualMachineId": vm(),
                    "ipConfigurations": [{ "properties": {
                        "subnet": { "id": subnet() },
                        "loadBalancerBackendAddressPools": [{ "id": format!("{}/backendAddressPools/web", lb()) }],
                    } }],
                }),
            ),
            row(
                &pe_nic(),
                "Microsoft.Network/networkInterfaces",
                json!({ "privateEndpointId": arm("data", "Microsoft.Network/privateEndpoints/vault-pe") }),
            ),
            row(
                &lb(),
                "Microsoft.Network/loadBalancers",
                json!({ "skuName": "Standard" }),
            ),
            row(&vnet(), "Microsoft.Network/virtualNetworks", json!({})),
            row(
                &site(),
                "Microsoft.Web/sites",
                json!({ "kind": "app", "defaultHostName": "checkout.azurewebsites.net",
                        "hostNames": ["checkout.azurewebsites.net", "shop.example.com"] }),
            ),
        ];
        if !*self.nsg_gone.lock() {
            rows.push(row(
                &nsg(),
                "Microsoft.Network/networkSecurityGroups",
                json!({ "securityRules": [
                    { "properties": { "direction": "Inbound", "access": "Allow", "protocol": "Tcp",
                      "sourceAddressPrefix": "Internet", "destinationPortRange": "443", "priority": 100 } }
                ] }),
            ));
        }
        rows
    }

    fn subnet_rows() -> Vec<Value> {
        vec![row(
            &subnet(),
            "Microsoft.Network/virtualNetworks/subnets",
            json!({ "name": "vnet-1/app", "addressPrefix": "10.0.1.0/24",
                    "networkSecurityGroupId": nsg(), "networkSubnetCount": 1 }),
        )]
    }
}

async fn handle(
    State(fake): State<Arc<FakeAzure>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    if path.starts_with("/azure-login/") {
        return json_response(
            StatusCode::OK,
            json!({ "access_token": "arm-token", "expires_in": 3600 }),
        );
    }
    let second = *fake.second.lock();
    if path == "/azure/subscriptions" {
        if *fake.subscriptions_fail.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": { "code": "BadRequest", "message": "Not just now." } }),
            );
        }
        let mut listed = vec![
            json!({ "subscriptionId": SUBSCRIPTION, "displayName": "Production", "state": "Enabled" }),
        ];
        if matches!(second, Second::Readable | Second::Empty) {
            listed.push(
                json!({ "subscriptionId": SECOND, "displayName": "Data", "state": "Enabled" }),
            );
        }
        return json_response(StatusCode::OK, json!({ "value": listed }));
    }
    if path == "/azure/providers/Microsoft.ResourceGraph/resources" && method == Method::POST {
        let asked: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        fake.graph.lock().push(asked.clone());
        if *fake.graph_refused.lock() {
            return json_response(
                StatusCode::UNAUTHORIZED,
                json!({ "error": { "code": "InvalidAuthenticationToken", "message": "The access token is invalid." } }),
            );
        }
        if *fake.graph_unavailable.lock() {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": { "code": "InternalServerError", "message": "Try again." } }),
            );
        }
        let query = asked["query"].as_str().unwrap_or_default();
        if query.contains("mv-expand") {
            if *fake.subnets_fail.lock() {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": { "code": "BadRequest", "message": "Please provide below info when asking for support." } }),
                );
            }
            return json_response(StatusCode::OK, json!({ "data": FakeAzure::subnet_rows() }));
        }
        // Two pages: the first three rows, then the rest.
        let mut rows = fake.main_rows();
        let asked_for_second = asked["subscriptions"]
            .as_array()
            .is_some_and(|ids| ids.contains(&json!(SECOND)));
        if asked_for_second && second == Second::Readable {
            rows.push(row(
                &second_nsg(),
                "Microsoft.Network/networkSecurityGroups",
                json!({ "subscriptionId": SECOND }),
            ));
        }
        if asked["options"]["$skipToken"].as_str() == Some("page-2") {
            return json_response(StatusCode::OK, json!({ "data": rows[3..] }));
        }
        return json_response(
            StatusCode::OK,
            json!({ "data": rows[..3], "$skipToken": "page-2" }),
        );
    }
    if path == format!("/azure/subscriptions/{SUBSCRIPTION}/resources") {
        *fake.listings.lock() += 1;
        let value: Vec<Value> = fake
            .main_rows()
            .iter()
            .map(|row| {
                json!({ "id": row["id"], "name": row["name"], "type": row["type"], "location": "westeurope" })
            })
            .collect();
        return json_response(StatusCode::OK, json!({ "value": value }));
    }
    if path == format!("/azure/subscriptions/{SECOND}/resources") {
        return match second {
            Second::Readable | Second::Empty => {
                json_response(StatusCode::OK, json!({ "value": [] }))
            }
            Second::NotNamed | Second::NoRole => json_response(
                StatusCode::FORBIDDEN,
                json!({ "error": { "code": "AuthorizationFailed", "message": "No role on it." } }),
            ),
        };
    }
    if path.ends_with("/providers/Microsoft.Insights/metricDefinitions") {
        return json_response(StatusCode::OK, json!({ "value": [] }));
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
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Inventory', $2)"#,
    )
    .bind(project_id)
    .bind(format!("inventory-{}", project_id.simple()))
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
    // Its costs were read an hour ago: this read is about its resources.
    let state = json!({ "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)), "costsVersion": 4,
                        "savingsReadAt": iso(now - Duration::hours(1)) });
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

/// A resource as the connection keeps it.
#[derive(Debug, Clone)]
struct Kept {
    id: Uuid,
    name: String,
    resource_type: String,
    archived: bool,
    tags: Value,
    properties: Value,
    relationships: Value,
    endpoints: Value,
    fingerprint: Option<String>,
    inventoried_at: Option<DateTime<Utc>>,
    version: i32,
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

    /// The connection's resources, by their id in Azure.
    async fn kept(&self, provider_id: &str) -> Result<Kept, AnyError> {
        let row = sqlx::query(
            r#"SELECT "_id", "name", COALESCE("cloudResourceType", '') AS "type",
                      COALESCE("isArchived", FALSE) AS "archived", "cloudTags", "cloudProperties",
                      "cloudRelationships", "cloudEndpoints", "cloudInventoryFingerprint",
                      "inventoriedAt", "version"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "cloudConnectionId" = $2
                 AND LOWER("providerResourceId") = LOWER($3)"#,
        )
        .bind(self.project_id)
        .bind(self.connection_id)
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| format!("{provider_id} is not kept"))?;
        Ok(Kept {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            resource_type: row.try_get("type")?,
            archived: row.try_get("archived")?,
            tags: row
                .try_get::<Option<Value>, _>("cloudTags")?
                .unwrap_or(Value::Null),
            properties: row
                .try_get::<Option<Value>, _>("cloudProperties")?
                .unwrap_or(Value::Null),
            relationships: row
                .try_get::<Option<Value>, _>("cloudRelationships")?
                .unwrap_or(Value::Null),
            endpoints: row
                .try_get::<Option<Value>, _>("cloudEndpoints")?
                .unwrap_or(Value::Null),
            fingerprint: row.try_get("cloudInventoryFingerprint")?,
            inventoried_at: row.try_get("inventoriedAt")?,
            version: row.try_get("version")?,
        })
    }

    async fn count(&self) -> Result<i64, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "CloudResource"
               WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "isArchived" = FALSE"#,
        )
        .bind(self.project_id)
        .bind(self.connection_id)
        .fetch_one(&self.pool)
        .await?)
    }

    fn graph_queries(&self) -> usize {
        self.fake.graph.lock().len()
    }

    /// The connection names both subscriptions, and the app may read them.
    async fn name_both(&self) -> TestResult {
        *self.fake.second.lock() = Second::Readable;
        sqlx::query(r#"UPDATE "CloudConnection" SET "config" = "config" || $2 WHERE "_id" = $1"#)
            .bind(self.connection_id)
            .bind(json!({ "subscriptionIds": format!("{SUBSCRIPTION}, {SECOND}") }))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn has(relationships: &Value, kind: &str, target: &str) -> bool {
    relationships.as_array().is_some_and(|relationships| {
        relationships.iter().any(|relationship| {
            relationship["kind"] == kind
                && relationship["target"]
                    .as_str()
                    .is_some_and(|said| said.eq_ignore_ascii_case(target))
        })
    })
}

#[tokio::test]
async fn an_inventory_keeps_every_resource_with_what_it_is_and_what_it_stands_to() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    // A label rule on a tag: the machine the read makes has no tags until the inventory lists it.
    let project = w.project_id.to_string();
    let label = seed(
        &w.pool,
        &project,
        "Label",
        json!({ "name": "Payments", "color": "#000000" }),
    )
    .await?;
    let rule = seed(
        &w.pool,
        &project,
        "CloudResourceLabelRule",
        json!({ "name": "Payments team", "cloudTagPattern": "^team=payments$" }),
    )
    .await?;
    link(
        &w.pool,
        ("CloudResourceLabelRule", &rule),
        "labelsToAdd",
        &label,
    )
    .await?;

    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert_eq!(pulled.summary["status"], "success", "{}", pulled.summary);
    assert_eq!(
        pulled.state["inventoryListedAt"],
        iso(now),
        "{}",
        pulled.state
    );
    // Every resource listed is kept: the machine, its interface, the private endpoint's, the
    // load balancer, the network, the site, the security group and the subnet.
    assert_eq!(w.count().await?, 8);
    assert_eq!(pulled.summary["resourceCount"], 8, "{}", pulled.summary);
    assert_eq!(pulled.summary["newResources"], 8, "{}", pulled.summary);

    // The queries asked: the inventory's, a page at a time, over the subscription; the subnets'.
    let graph = w.fake.graph.lock().clone();
    assert_eq!(graph.len(), 3, "{graph:?}");
    assert_eq!(graph[0]["query"], build_inventory_query());
    assert_eq!(graph[0]["subscriptions"], json!([SUBSCRIPTION]));
    assert_eq!(
        graph[0]["options"],
        json!({ "$top": 1000, "resultFormat": "objectArray" })
    );
    assert_eq!(graph[1]["options"]["$skipToken"], "page-2");
    assert_eq!(graph[2]["query"], build_subnet_query());

    let machine = w.kept(&vm()).await?;
    assert_eq!(machine.name, "web-01");
    assert_eq!(machine.tags, json!({ "env": "prod", "team": "payments" }));
    assert_eq!(
        machine.properties,
        json!({ "vmSize": "Standard_D2s_v3", "powerState": "VM running", "osType": "Linux" })
    );
    // It runs where its interface does, and is guarded by what guards the interface's subnet.
    assert!(
        has(&machine.relationships, "runs-in", &subnet()),
        "{}",
        machine.relationships
    );
    assert!(has(&machine.relationships, "runs-in", &vnet()));
    assert!(has(&machine.relationships, "protected-by", &nsg()));
    assert_eq!(machine.inventoried_at, Some(now));
    assert_eq!(machine.fingerprint.as_deref().map(str::len), Some(64));
    // Its tag matched the rule once the inventory gave it its tags.
    let (labels, _) = ruled(&w.pool, "CloudResource", &machine.id.to_string()).await?;
    assert_eq!(labels, vec![label.clone()]);

    let balancer = w.kept(&lb()).await?;
    assert!(
        has(&balancer.relationships, "routes-to", &nic()),
        "{}",
        balancer.relationships
    );
    assert!(has(&balancer.relationships, "routes-to", &vm()));
    let guard = w.kept(&nsg()).await?;
    assert_eq!(
        guard.resource_type,
        "Microsoft.Network/networkSecurityGroups"
    );
    // A direction with no rules keeps no line: an empty list is not kept.
    assert_eq!(
        guard.properties,
        json!({ "inbound": ["Allow tcp:443 from Internet (100)"] })
    );
    let app_subnet = w.kept(&subnet()).await?;
    assert_eq!(app_subnet.name, "vnet-1/app");
    assert_eq!(app_subnet.properties["addressPrefix"], "10.0.1.0/24");
    assert!(has(&app_subnet.relationships, "runs-in", &vnet()));
    let checkout = w.kept(&site()).await?;
    assert_eq!(
        checkout.endpoints,
        json!(["checkout.azurewebsites.net", "shop.example.com"])
    );

    // The private endpoint's interface has no metrics: the reads leave it out.
    assert_eq!(
        pulled.state["azureResourcesWithoutMetrics"],
        json!([pe_nic().to_lowercase()])
    );
    // The subscription is named as Azure names it, and listed in full now.
    let account = sqlx::query(
        r#"SELECT "providerAccountName", "inventoryListedAt", "resourceCount" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "accountId" = $2"#,
    )
    .bind(w.project_id)
    .bind(SUBSCRIPTION)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(
        account
            .try_get::<Option<String>, _>("providerAccountName")?
            .as_deref(),
        Some("Production")
    );
    assert_eq!(
        account.try_get::<Option<DateTime<Utc>>, _>("inventoryListedAt")?,
        Some(now)
    );
    assert_eq!(account.try_get::<Option<i32>, _>("resourceCount")?, Some(8));
    Ok(())
}

#[tokio::test]
async fn a_listing_that_says_the_same_only_marks_its_resources_listed_and_one_gone_is_archived(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.read(now).await?;
    let first = w.kept(&vm()).await?;

    // Within the half hour nothing is listed again.
    w.read(now + Duration::minutes(15)).await?;
    assert_eq!(w.graph_queries(), 3);

    // Past it, the same listing: the machine is only marked listed.
    let later = now + Duration::minutes(31);
    let pulled = w.read(later).await?;
    assert_eq!(pulled.summary["status"], "success", "{}", pulled.summary);
    assert_eq!(w.graph_queries(), 6);
    let same = w.kept(&vm()).await?;
    assert_eq!(same.fingerprint, first.fingerprint);
    assert_eq!(same.inventoried_at, Some(later));
    assert_eq!(
        same.version, first.version,
        "an unchanged listing is no edit"
    );
    assert_eq!(pulled.summary["newResources"], 0, "{}", pulled.summary);

    // The machine is retagged, the security group is gone and the subnets cannot be listed.
    *w.fake.retagged.lock() = true;
    *w.fake.nsg_gone.lock() = true;
    *w.fake.subnets_fail.lock() = true;
    let latest = now + Duration::minutes(62);
    let pulled = w.read(latest).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    let warnings = pulled.summary["warnings"].to_string();
    assert!(
        warnings.contains("Could not list the subnets: "),
        "{warnings}"
    );
    let retagged = w.kept(&vm()).await?;
    assert_eq!(retagged.tags["tier"], "gold");
    assert_ne!(retagged.fingerprint, first.fingerprint);
    assert!(retagged.version > first.version);
    assert!(w.kept(&nsg()).await?.archived, "gone from a full listing");
    // A subnet whose listing failed says nothing about whether it is gone.
    assert!(!w.kept(&subnet()).await?.archived);
    assert_eq!(pulled.summary["archivedResources"], 1, "{}", pulled.summary);
    Ok(())
}

#[tokio::test]
async fn the_reads_own_listing_never_archives_what_the_inventory_alone_keeps() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.read(now).await?;
    assert!(!w.kept(&nsg()).await?.archived);
    // An hour on the read lists the subscription again; the inventory cannot list it for now.
    *w.fake.graph_unavailable.lock() = true;
    let pulled = w.read(now + Duration::minutes(61)).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert_eq!(*w.fake.listings.lock(), 2, "the read listed again");
    assert!(pulled.summary["warnings"]
        .to_string()
        .contains("Could not list the account's resources: "));
    // The security group and the subnet publish no metrics: the read does not list them, and
    // they are not gone.
    assert!(!w.kept(&nsg()).await?.archived);
    assert!(!w.kept(&subnet()).await?.archived);
    assert!(!w.kept(&vm()).await?.archived);
    Ok(())
}

#[tokio::test]
async fn resource_graph_refusing_the_credential_fails_the_read() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.graph_refused.lock() = true;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.summary["status"], "failed", "{}", pulled.summary);
    assert_eq!(pulled.summary["failureKind"], "authentication");
    assert!(pulled
        .last_error
        .as_deref()
        .is_some_and(|error| error.contains("resource graph query failed with HTTP 401")));
    // The read state is left as it was: the inventory lists again on the next read.
    assert!(
        pulled.state.get("inventoryListedAt").is_none(),
        "{}",
        pulled.state
    );
    Ok(())
}

#[tokio::test]
async fn nothing_of_a_subscription_the_app_may_no_longer_read_is_archived() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.name_both().await?;
    w.read(now).await?;
    assert!(!w.kept(&second_nsg()).await?.archived);

    // The app's role is taken away, and a security group of the other subscription is deleted.
    *w.fake.second.lock() = Second::NoRole;
    *w.fake.nsg_gone.lock() = true;
    let pulled = w.read(now + Duration::minutes(31)).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert!(
        !w.kept(&second_nsg()).await?.archived,
        "nobody could look for it"
    );
    assert!(
        w.kept(&nsg()).await?.archived,
        "gone from a subscription that was read"
    );
    let asked = w.fake.graph.lock().last().cloned().unwrap_or_default();
    assert_eq!(asked["subscriptions"], json!([SUBSCRIPTION]));
    // What the clean-up may tell of it ended with the last read that had it (#18849).
    let told = account_reads_of(pulled.state.as_object().ok_or("no read state")?);
    let listed_at = |subscription: &str| told.get(subscription).and_then(|told| told.listed_at);
    assert_eq!(listed_at(SUBSCRIPTION), Some(now + Duration::minutes(31)));
    assert_eq!(listed_at(SECOND), Some(now));
    assert!(told.values().all(|told| told.left_at.is_none()), "{told:?}");

    // The connection says which one it is and which role to give, also in the reads that do
    // not list.
    let expected = format!("The app may not read subscription {SECOND}: ");
    let between = w.read(now + Duration::minutes(36)).await?;
    for warnings in [
        pulled.summary["warnings"].to_string(),
        between.summary["warnings"].to_string(),
    ] {
        assert!(warnings.contains(&expected), "{warnings}");
        assert!(warnings.contains("Monitoring Reader role"), "{warnings}");
    }

    // The role is given again: nothing had gone, and there is nothing left to say.
    *w.fake.second.lock() = Second::Readable;
    let back = w.read(now + Duration::minutes(67)).await?;
    assert!(!back.summary["warnings"].to_string().contains(&expected));
    assert!(!w.kept(&second_nsg()).await?.archived);
    Ok(())
}

#[tokio::test]
async fn a_readable_subscription_with_nothing_left_in_it_has_its_resources_archived() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.name_both().await?;
    w.read(now).await?;

    // The first listing without it may have come before Resource Graph knew of a new role.
    *w.fake.second.lock() = Second::Empty;
    let first = w.read(now + Duration::minutes(31)).await?;
    assert_eq!(first.summary["archivedResources"], 0, "{}", first.summary);
    assert!(!w.kept(&second_nsg()).await?.archived);

    let second = w.read(now + Duration::minutes(62)).await?;
    assert_eq!(second.summary["archivedResources"], 1, "{}", second.summary);
    assert!(w.kept(&second_nsg()).await?.archived);
    Ok(())
}

#[tokio::test]
async fn nothing_is_archived_when_the_readable_subscriptions_cannot_be_listed() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.name_both().await?;
    w.read(now).await?;

    *w.fake.subscriptions_fail.lock() = true;
    *w.fake.nsg_gone.lock() = true;
    *w.fake.second.lock() = Second::NoRole;
    let pulled = w.read(now + Duration::minutes(31)).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert_eq!(pulled.summary["archivedResources"], 0, "{}", pulled.summary);
    assert!(!w.kept(&nsg()).await?.archived);
    assert!(!w.kept(&second_nsg()).await?.archived);
    let warnings = pulled.summary["warnings"].to_string();
    assert!(
        warnings.contains("Could not list the subscriptions the app may read"),
        "{warnings}"
    );

    // Listed again: what is gone is archived.
    *w.fake.subscriptions_fail.lock() = false;
    w.read(now + Duration::minutes(62)).await?;
    assert!(w.kept(&nsg()).await?.archived);
    assert!(!w.kept(&second_nsg()).await?.archived);
    Ok(())
}
