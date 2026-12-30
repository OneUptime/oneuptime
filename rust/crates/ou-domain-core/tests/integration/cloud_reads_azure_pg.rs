//! Live PostgreSQL tests of a cloud connection's read of its Azure subscriptions
//! (`CloudConnection:Read`, #14927), against a fake Microsoft Entra ID and Resource Manager, as
//! Node's `AzureCloudConnector.read` and `CloudConnectionPullRunner` read them:
//! - the read lists the subscriptions the app may read and their resources, and keeps each
//!   resource of a type OneUptime reads metrics of as a Cloud Resource linked to the connection:
//!   not a network security group, which the inventory lists alone, nor an alert rule, a type
//!   the catalog does not know;
//! - within the hour the next read lists nothing and keeps the resources it holds seen; past it,
//!   a resource no longer listed in a subscription listed in full is archived;
//! - the virtual machine's key metrics are read with the metrics its definitions offer, kept in
//!   the connection's state, and handed to the metrics ingest as the azure_monitor receiver
//!   writes them; the next read asks from where the last one stopped;
//! - a machine Azure refuses its type's metrics for (it publishes fewer) is read again with its
//!   own definitions, kept a day, and read with them from then on;
//! - machines of one subscription, Region and type are read in batches from Azure Monitor's
//!   regional data plane, signed in for it; a batch Azure refuses is read a machine at a time,
//!   said, and batches stay off a day;
//! - a call Azure throttles is asked again after the wait it asked for;
//! - a metric Azure does not serve for a machine is said, kept in the connection's state and not
//!   asked for again for a day; a resource the inventory found to have no metrics is not asked;
//! - a metric a person added for every machine rides in each machine's call; one added for a
//!   machine alone is asked of that machine alone; one split by a dimension is read in a call of
//!   its own, its busiest values, a series each stored with its value;
//! - a refused credential fails the read.

use super::many_cloud_resources;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_reads::azure_read::load_known;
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
const VM2: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-02";
const DATABASE: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/data/providers/Microsoft.Sql/servers/sql-01/databases/orders";
const NSG: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Network/networkSecurityGroups/web-nsg";
const ALERT: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Insights/metricAlerts/cpu-high";
const SITE: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/shop/providers/Microsoft.Web/sites/checkout";
const VM3: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-03";
const COSMOS: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/data/providers/Microsoft.DocumentDB/databaseAccounts/orders-db";
/// What a token for Azure Monitor's regional data plane is asked for.
const METRICS_SCOPE: &str = "https://metrics.monitor.azure.com/.default";

#[derive(Default)]
struct FakeAzure {
    /// The paths asked for.
    paths: Mutex<Vec<String>>,
    /// The database is no longer listed.
    database_gone: Mutex<bool>,
    /// Every sign-in is refused.
    refuse: Mutex<bool>,
    /// The queries of the metric calls.
    metric_queries: Mutex<Vec<String>>,
    /// A second machine is listed, which publishes fewer metrics.
    second_vm: Mutex<bool>,
    /// The queries of its metric calls.
    second_queries: Mutex<Vec<String>>,
    /// An App Service site is listed.
    site: Mutex<bool>,
    /// A third machine is listed, which publishes what the first does.
    third_vm: Mutex<bool>,
    /// The scopes tokens were asked for.
    scopes: Mutex<Vec<String>>,
    /// The batch calls: their path, query and the resources each asked for.
    batches: Mutex<Vec<(String, String, Vec<String>)>>,
    /// Every batch is refused with this status and body.
    refuse_batches: Mutex<Option<(StatusCode, Value)>>,
    /// The next so many single metric calls are throttled, asking for a second's wait.
    throttle_next: Mutex<usize>,
    /// A metric the machines' answers say Azure does not serve, in the metric's own error.
    unserved: Mutex<Option<String>>,
    /// A Cosmos DB account is listed.
    cosmos: Mutex<bool>,
    /// The queries of its metric calls.
    cosmos_queries: Mutex<Vec<String>>,
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// A query's value, decoded.
fn query_value(query: &str, name: &str) -> String {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
        .map(|value| {
            percent_encoding::percent_decode_str(value)
                .decode_utf8_lossy()
                .to_string()
        })
        .unwrap_or_default()
}

/// A machine's answer for the metrics named, as Azure Monitor answers a call of one resource:
/// each metric's points, or its own error where the fake says Azure does not serve it.
fn machine_answer(
    fake: &FakeAzure,
    names: &str,
    value_of: impl Fn(&str) -> [f64; 2],
) -> Vec<Value> {
    machine_answer_split(fake, names, "", value_of)
}

/// The same, split by a dimension: a series per value of it, the dimension named in lower case
/// as Azure Monitor answers it.
fn machine_answer_split(
    fake: &FakeAzure,
    names: &str,
    split_by: &str,
    value_of: impl Fn(&str) -> [f64; 2],
) -> Vec<Value> {
    let unserved = fake.unserved.lock().clone();
    names
        .split(',')
        .map(|name| {
            if unserved.as_deref() == Some(name) {
                return json!({ "name": { "value": name }, "errorCode": "BadRequest",
                    "errorMessage": "Sampling type is not found: Total." });
            }
            let field = if name == "Percentage CPU"
                || name == "Data Disk Read Bytes/sec"
                || name == "ServerSideLatency"
            {
                "average"
            } else {
                "total"
            };
            if !split_by.is_empty() {
                let series: Vec<Value> = ["0", "1"]
                    .iter()
                    .enumerate()
                    .map(|(at, value)| {
                        let mut point = serde_json::Map::new();
                        point.insert("timeStamp".to_string(), Value::from("2026-12-18T09:00:00Z"));
                        point.insert(field.to_string(), Value::from(at as f64 + 1.0));
                        json!({ "metadatavalues": [{ "name": { "value": split_by.to_lowercase() }, "value": value }],
                                "data": [Value::Object(point)] })
                    })
                    .collect();
                return json!({ "name": { "value": name }, "unit": "BytesPerSecond", "errorCode": "Success", "timeseries": series });
            }
            let [first, second] = value_of(name);
            let point = |at: &str, value: f64| {
                let mut point = serde_json::Map::new();
                point.insert("timeStamp".to_string(), Value::from(at));
                point.insert(field.to_string(), Value::from(value));
                Value::Object(point)
            };
            json!({ "name": { "value": name }, "unit": "Percent", "errorCode": "Success", "timeseries": [{ "data": [
                point("2026-12-18T09:00:00Z", first),
                point("2026-12-18T09:01:00Z", second)
            ]}]})
        })
        .collect()
}

async fn handle(
    State(fake): State<Arc<FakeAzure>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    fake.paths.lock().push(path.clone());
    if path.starts_with("/azure-login/") {
        let form = String::from_utf8_lossy(&body).to_string();
        fake.scopes.lock().push(query_value(&form, "scope"));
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
    if method == Method::POST
        && path
            == format!("/azure-metrics/westeurope/subscriptions/{SUBSCRIPTION}/metrics:getBatch")
    {
        let query = uri.query().unwrap_or_default().to_string();
        let asked: Vec<String> = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|body| body["resourceids"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect();
        fake.batches
            .lock()
            .push((path.clone(), query.clone(), asked.clone()));
        if let Some((status, body)) = fake.refuse_batches.lock().clone() {
            return json_response(status, body);
        }
        let names = query_value(&query, "metricnames");
        // The second machine publishes no Network In Total: the batch is refused as a call of
        // it alone would be.
        if names.contains("Network") && asked.iter().any(|id| id == VM2) {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "code": "BadRequest", "message": "Failed to find metric configuration for provider: Microsoft.Compute, resource Type: virtualMachines, metric: Network In Total, Valid metrics: Percentage CPU" }),
            );
        }
        let values: Vec<Value> = asked
            .iter()
            .map(|id| {
                let own = |_: &str| -> [f64; 2] {
                    if id == VM2 {
                        [99.0, 99.0]
                    } else if id == VM3 {
                        [3.0, 4.0]
                    } else {
                        [12.5, 40.0]
                    }
                };
                json!({ "resourceid": id, "value": machine_answer(&fake, &names, own) })
            })
            .collect();
        return json_response(StatusCode::OK, json!({ "values": values }));
    }
    if path == format!("/azure{COSMOS}/providers/Microsoft.Insights/metricDefinitions") {
        // Microsoft still publishes the latency it retires, beside what replaces it.
        return json_response(
            StatusCode::OK,
            json!({ "value": [
                { "name": { "value": "TotalRequests" }, "unit": "Count", "primaryAggregationType": "Count",
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }] },
                { "name": { "value": "ServerSideLatency" }, "unit": "MilliSeconds", "primaryAggregationType": "Average",
                  "supportedAggregationTypes": ["Average", "Minimum", "Maximum"],
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }] },
                { "name": { "value": "ServerSideLatencyDirect" }, "unit": "MilliSeconds", "primaryAggregationType": "Average",
                  "supportedAggregationTypes": ["Average", "Minimum", "Maximum"],
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }] }
            ]}),
        );
    }
    if path == format!("/azure{COSMOS}/providers/Microsoft.Insights/metrics") {
        let query = uri.query().unwrap_or_default().to_string();
        fake.cosmos_queries.lock().push(query.clone());
        let names = query_value(&query, "metricnames");
        return json_response(
            StatusCode::OK,
            json!({ "value": machine_answer(&fake, &names, |_| [8.0, 9.0]) }),
        );
    }
    if path == format!("/azure{VM3}/providers/Microsoft.Insights/metricDefinitions") {
        return json_response(
            StatusCode::OK,
            json!({ "value": [
                { "name": { "value": "Percentage CPU" }, "unit": "Percent", "primaryAggregationType": "Average",
                  "supportedAggregationTypes": ["Average", "Minimum", "Maximum"],
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }] },
                { "name": { "value": "Network In Total" }, "unit": "Bytes", "primaryAggregationType": "Total",
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }] }
            ]}),
        );
    }
    if path == format!("/azure{VM3}/providers/Microsoft.Insights/metrics") {
        let query = uri.query().unwrap_or_default().to_string();
        fake.metric_queries.lock().push(query.clone());
        let names = query_value(&query, "metricnames");
        return json_response(
            StatusCode::OK,
            json!({ "value": machine_answer(&fake, &names, |_| [3.0, 4.0]) }),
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
    if path == format!("/azure{VM}/providers/Microsoft.Insights/metricDefinitions") {
        return json_response(
            StatusCode::OK,
            json!({ "value": [
                { "name": { "value": "Percentage CPU" }, "unit": "Percent", "primaryAggregationType": "Average",
                  "supportedAggregationTypes": ["Average", "Minimum", "Maximum"],
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }, { "timeGrain": "PT1H" }] },
                { "name": { "value": "Network In Total" }, "unit": "Bytes", "primaryAggregationType": "Total",
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }] },
                { "name": { "value": "Data Disk Read Bytes/sec" }, "unit": "BytesPerSecond", "primaryAggregationType": "Average",
                  "supportedAggregationTypes": ["Average", "Maximum"],
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }] }
            ]}),
        );
    }
    if path == format!("/azure{VM2}/providers/Microsoft.Insights/metricDefinitions") {
        return json_response(
            StatusCode::OK,
            json!({ "value": [
                { "name": { "value": "Percentage CPU" }, "unit": "Percent", "primaryAggregationType": "Average",
                  "metricAvailabilities": [{ "timeGrain": "PT1M" }] }
            ]}),
        );
    }
    if path == format!("/azure{VM2}/providers/Microsoft.Insights/metrics") {
        let query = uri.query().unwrap_or_default().to_string();
        fake.second_queries.lock().push(query.clone());
        if query.contains("Network") {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "code": "BadRequest", "message": "Failed to find metric configuration for provider: Microsoft.Compute, resource Type: virtualMachines, metric: Network In Total, Valid metrics: Percentage CPU" }),
            );
        }
        return json_response(
            StatusCode::OK,
            json!({ "value": [{ "name": { "value": "Percentage CPU" }, "unit": "Percent", "timeseries": [{ "data": [
                { "timeStamp": "2026-12-18T09:00:00Z", "average": 7.0 }
            ]}]}]}),
        );
    }
    if path == format!("/azure{VM}/providers/Microsoft.Insights/metrics") {
        let query = uri.query().unwrap_or_default().to_string();
        fake.metric_queries.lock().push(query.clone());
        {
            let mut throttle = fake.throttle_next.lock();
            if *throttle > 0 {
                *throttle -= 1;
                let mut response = json_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    json!({ "code": "TooManyRequests", "message": "Too many requests. Retry after a second." }),
                );
                response
                    .headers_mut()
                    .insert("retry-after", axum::http::HeaderValue::from_static("1"));
                return response;
            }
        }
        let names = query_value(&query, "metricnames");
        let split_by = query_value(&query, "%24filter")
            .split(' ')
            .next()
            .unwrap_or("")
            .to_string();
        return json_response(
            StatusCode::OK,
            json!({ "value": machine_answer_split(&fake, &names, &split_by, |_| [12.5, 40.0]) }),
        );
    }
    if path == format!("/azure/subscriptions/{SUBSCRIPTION}/resources") {
        let mut value = vec![
            json!({ "id": VM, "name": "web-01", "type": "Microsoft.Compute/virtualMachines", "location": "westeurope" }),
            json!({ "id": NSG, "name": "web-nsg", "type": "Microsoft.Network/networkSecurityGroups", "location": "westeurope" }),
            json!({ "id": ALERT, "name": "cpu-high", "type": "Microsoft.Insights/metricAlerts", "location": "global" }),
        ];
        if *fake.site.lock() {
            value.push(json!({ "id": SITE, "name": "checkout", "type": "Microsoft.Web/sites", "location": "westeurope" }));
        }
        if *fake.second_vm.lock() {
            value.push(json!({ "id": VM2, "name": "web-02", "type": "Microsoft.Compute/virtualMachines", "location": "westeurope" }));
        }
        if *fake.third_vm.lock() {
            value.push(json!({ "id": VM3, "name": "web-03", "type": "Microsoft.Compute/virtualMachines", "location": "westeurope" }));
        }
        if *fake.cosmos.lock() {
            value.push(json!({ "id": COSMOS, "name": "orders-db", "type": "Microsoft.DocumentDB/databaseAccounts", "location": "westeurope" }));
        }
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

/// What the read handed the metrics ingest.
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

struct World {
    pool: PgPool,
    fake: Arc<FakeAzure>,
    ingest: Arc<RecordingIngest>,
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
        ingest,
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

    /// The read's own listings of a subscription's resources (not the inventory's queries of
    /// Resource Graph, `/providers/Microsoft.ResourceGraph/resources`).
    fn listings(&self) -> usize {
        self.fake
            .paths
            .lock()
            .iter()
            .filter(|path| {
                path.starts_with("/azure/subscriptions/") && path.ends_with("/resources")
            })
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

/// A project may be allowed more than ten thousand resources: the metrics of all are asked for
/// (#17561).
#[tokio::test]
async fn every_resource_of_a_large_connection_is_known_to_its_read() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool, time("2026-12-18T10:07:30Z")).await?;
    many_cloud_resources::add(&w.pool, w.connection_id, SUBSCRIPTION, 10_001, false).await?;
    let known = load_known(&w.pool, w.project_id, w.connection_id).await?;
    assert_eq!(known.len(), 10_001);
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

/// The points of a stored metric in the exports, with the ARM id each is of.
fn points_of(payloads: &[Value], metric: &str) -> Vec<(String, f64)> {
    let mut points = Vec::new();
    for payload in payloads {
        for resource in payload["resourceMetrics"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            for entry in resource["scopeMetrics"][0]["metrics"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                if entry["name"] != metric {
                    continue;
                }
                for point in entry["gauge"]["dataPoints"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                {
                    let arm_id = point["attributes"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        .iter()
                        .find(|attribute| attribute["key"] == "azuremonitor.resource_id")
                        .and_then(|attribute| attribute["value"]["stringValue"].as_str())
                        .unwrap_or_default()
                        .to_string();
                    if let Some(value) = point["asDouble"].as_f64() {
                        points.push((arm_id, value));
                    }
                }
            }
        }
    }
    points
}

#[tokio::test]
async fn the_key_metrics_are_read_as_the_definitions_offer_and_carry_on() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_percentage_cpu_average"),
        vec![(VM.to_string(), 12.5), (VM.to_string(), 40.0)]
    );
    assert_eq!(
        points_of(&imported, "azure_network_in_total_total"),
        vec![(VM.to_string(), 12.5), (VM.to_string(), 40.0)]
    );
    assert_eq!(pulled.summary["pointsWritten"], 4, "{}", pulled.summary);
    // The selection is kept, as an Azure stream's decoder reads it too.
    let kept = &pulled.state["azureMetricDefinitions"]["microsoft.compute/virtualmachines"];
    assert_eq!(kept["metrics"][0]["name"], "Percentage CPU", "{kept}");
    assert_eq!(kept["metrics"][0]["grain"], "PT1M", "{kept}");
    // The minute's window moved on to where it read to.
    assert_eq!(
        pulled.state["cursors"]["60"], "2026-12-18T10:03:00.000Z",
        "{}",
        pulled.state
    );
    // Average and Total are not both served by each metric: two calls.
    let queries = w.fake.metric_queries.lock().clone();
    assert_eq!(queries.len(), 2, "{queries:?}");
    assert!(
        queries.iter().all(|query| query
            .contains("timespan=2026-12-18T09%3A03%3A00.000Z%2F2026-12-18T10%3A03%3A00.000Z")),
        "{queries:?}"
    );

    // The next read asks from where the last one stopped.
    let pulled = w.read(now + Duration::minutes(15)).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let queries = w.fake.metric_queries.lock().clone();
    assert!(
        queries[2..].iter().all(|query| query
            .contains("timespan=2026-12-18T10%3A03%3A00.000Z%2F2026-12-18T10%3A18%3A00.000Z")),
        "{queries:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_machine_azure_refused_its_types_metrics_for_is_read_with_its_own() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.second_vm.lock() = true;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let imported = w.ingest.imported.lock().clone();
    let second: Vec<f64> = points_of(&imported, "azure_percentage_cpu_average")
        .into_iter()
        .filter(|(arm_id, _)| arm_id == VM2)
        .map(|(_, value)| value)
        .collect();
    assert_eq!(
        second,
        vec![7.0],
        "only the second read's points of it are kept"
    );
    assert!(points_of(&imported, "azure_network_in_total_total")
        .iter()
        .all(|(arm_id, _)| arm_id != VM2));
    let own = &pulled.state["azureResourceMetricDefinitions"][VM2.to_lowercase()];
    assert_eq!(
        own["metrics"][0]["name"], "Percentage CPU",
        "{}",
        pulled.state
    );
    assert_eq!(own["metrics"].as_array().map(Vec::len), Some(1));

    // Its type's batch of the metric it does not publish was refused for it, as a call of it
    // would be: that is no refusal of the type's batches.
    let batches = w.fake.batches.lock().clone();
    assert_eq!(batches.len(), 2, "{batches:?}");
    assert_eq!(pulled.state["azureMetricBatchesOff"], json!({}));

    // From then on it is read with its own: nothing it does not publish is asked, in a batch
    // with the first machine or alone.
    let asked = w.fake.second_queries.lock().len();
    let batched = w.fake.batches.lock().len();
    let pulled = w.read(now + Duration::minutes(15)).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let queries = w.fake.second_queries.lock().clone();
    let batches = w.fake.batches.lock().clone();
    let of_second: Vec<String> = queries[asked..]
        .iter()
        .cloned()
        .chain(
            batches[batched..]
                .iter()
                .filter(|(_, _, asked)| asked.iter().any(|id| id == VM2))
                .map(|(_, query, _)| query.clone()),
        )
        .collect();
    assert!(!of_second.is_empty(), "{queries:?} {batches:?}");
    assert!(
        of_second.iter().all(|query| !query.contains("Network")),
        "{of_second:?}"
    );
    Ok(())
}

/// The state a read starts from, set before it.
async fn set_state(w: &World, state: Value) -> TestResult {
    sqlx::query(r#"UPDATE "CloudConnection" SET "pullState" = $2 WHERE "_id" = $1"#)
        .bind(w.connection_id)
        .bind(state)
        .execute(&w.pool)
        .await?;
    Ok(())
}

fn warnings_of(pulled: &Pulled) -> Vec<String> {
    pulled.summary["warnings"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|warning| warning.as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn machines_of_a_region_are_read_in_batches_from_azure_monitors_regional_data_plane(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.third_vm.lock() = true;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // One batch per call of the type's metrics, both machines in each: no call of either alone.
    let batches = w.fake.batches.lock().clone();
    assert_eq!(batches.len(), 2, "{batches:?}");
    for (path, query, asked) in &batches {
        assert_eq!(
            path,
            &format!("/azure-metrics/westeurope/subscriptions/{SUBSCRIPTION}/metrics:getBatch")
        );
        assert_eq!(asked, &vec![VM.to_string(), VM3.to_string()]);
        assert_eq!(
            query_value(query, "metricnamespace"),
            "Microsoft.Compute/virtualMachines"
        );
        assert_eq!(query_value(query, "starttime"), "2026-12-18T09:03:00.000Z");
        assert_eq!(query_value(query, "endtime"), "2026-12-18T10:03:00.000Z");
        assert_eq!(query_value(query, "interval"), "PT1M");
    }
    assert!(w.fake.metric_queries.lock().is_empty());
    // Signed in for the data plane, as well as for Resource Manager.
    assert!(w
        .fake
        .scopes
        .lock()
        .iter()
        .any(|scope| scope == METRICS_SCOPE));
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_percentage_cpu_average"),
        vec![
            (VM.to_string(), 12.5),
            (VM.to_string(), 40.0),
            (VM3.to_string(), 3.0),
            (VM3.to_string(), 4.0)
        ]
    );
    assert_eq!(pulled.summary["pointsWritten"], 8, "{}", pulled.summary);
    assert_eq!(pulled.state["azureMetricBatchesOff"], json!({}));
    assert_eq!(pulled.state["azureMetricStatus"], json!({}));
    assert_eq!(
        pulled.state["cursors"]["60"], "2026-12-18T10:03:00.000Z",
        "{}",
        pulled.state
    );
    Ok(())
}

#[tokio::test]
async fn a_subscription_azure_refuses_batches_of_is_read_a_machine_at_a_time_for_a_day(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.third_vm.lock() = true;
    *w.fake.refuse_batches.lock() = Some((
        StatusCode::FORBIDDEN,
        json!({ "error": { "code": "AuthorizationFailed", "message": "The client does not have authorization to perform action 'Microsoft.Insights/Metrics/Read'." } }),
    ));
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // Refused: each machine is asked on its own, now, and its metrics are written.
    assert_eq!(w.fake.batches.lock().len(), 2);
    assert_eq!(w.fake.metric_queries.lock().len(), 4);
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_percentage_cpu_average").len(),
        4
    );
    let warnings = warnings_of(&pulled);
    assert!(
        warnings.iter().any(|warning| warning.starts_with(&format!(
            "Azure Monitor refused to read the metrics of subscription {SUBSCRIPTION} in batches: Azure metrics batch request failed with HTTP 403: "
        )) && warning.ends_with("They are read a resource at a time until 2026-12-19.")),
        "{warnings:?}"
    );
    assert_eq!(
        pulled.state["azureMetricBatchesOff"],
        json!({ SUBSCRIPTION: "2026-12-19T10:07:30.000Z" })
    );

    // Within the day no batch is asked; past it, batches are asked again.
    w.read(now + Duration::minutes(15)).await?;
    assert_eq!(w.fake.batches.lock().len(), 2);
    assert_eq!(w.fake.metric_queries.lock().len(), 8);
    *w.fake.refuse_batches.lock() = None;
    let pulled = w.read(now + Duration::hours(25)).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    assert_eq!(w.fake.batches.lock().len(), 4);
    assert_eq!(pulled.state["azureMetricBatchesOff"], json!({}));
    Ok(())
}

#[tokio::test]
async fn a_call_azure_throttles_is_asked_again_after_the_wait_it_asked_for() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.throttle_next.lock() = 1;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // Two calls, one of them asked twice.
    assert_eq!(w.fake.metric_queries.lock().len(), 3);
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_percentage_cpu_average").len(),
        2
    );
    assert_eq!(
        points_of(&imported, "azure_network_in_total_total").len(),
        2
    );
    assert!(
        !warnings_of(&pulled)
            .iter()
            .any(|warning| warning.contains("Azure Monitor")),
        "{}",
        pulled.summary
    );
    assert_eq!(pulled.state["azureMetricStatus"], json!({}));
    Ok(())
}

#[tokio::test]
async fn a_metric_azure_does_not_serve_is_said_kept_and_not_asked_for_a_day() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.unserved.lock() = Some("Network In Total".to_string());
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let warnings = warnings_of(&pulled);
    assert!(
        warnings.contains(&"Azure Monitor could not read Network In Total of 1 resource: it does not serve it for it (Sampling type is not found: Total.). It is not asked for again until 2026-12-19.".to_string()),
        "{warnings:?}"
    );
    assert_eq!(
        pulled.state["azureMetricStatus"][VM.to_lowercase()],
        json!({ "metrics": { "network in total": {
            "name": "Network In Total", "kind": "unsupported",
            "error": "Sampling type is not found: Total.",
            "since": "2026-12-18T10:07:30.000Z", "at": "2026-12-18T10:07:30.000Z",
            "until": "2026-12-19T10:07:30.000Z"
        }}}),
        "{}",
        pulled.state
    );
    // The CPU, which it serves, is written.
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_percentage_cpu_average").len(),
        2
    );
    assert!(points_of(&imported, "azure_network_in_total_total").is_empty());

    // Within the day it is not asked for, and what is kept of it stays.
    let asked = w.fake.metric_queries.lock().len();
    let pulled = w.read(now + Duration::minutes(15)).await?;
    let queries = w.fake.metric_queries.lock().clone();
    assert!(queries.len() > asked);
    assert!(
        queries[asked..]
            .iter()
            .all(|query| !query.contains("Network")),
        "{queries:?}"
    );
    assert_eq!(
        pulled.state["azureMetricStatus"][VM.to_lowercase()]["metrics"]["network in total"]
            ["since"],
        "2026-12-18T10:07:30.000Z"
    );

    // Past it, it is asked again - and served now, it is cleared.
    *w.fake.unserved.lock() = None;
    let asked = w.fake.metric_queries.lock().len();
    let pulled = w.read(now + Duration::hours(25)).await?;
    let queries = w.fake.metric_queries.lock().clone();
    assert!(
        queries[asked..]
            .iter()
            .any(|query| query.contains("Network")),
        "{queries:?}"
    );
    assert_eq!(pulled.state["azureMetricStatus"], json!({}));
    Ok(())
}

#[tokio::test]
async fn a_resource_the_inventory_found_without_metrics_is_not_asked_about() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    set_state(
        &w,
        json!({
            "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)), "costsVersion": 4,
            "azureResourcesWithoutMetrics": [VM.to_uppercase()],
            "azureMetricStatus": { VM.to_lowercase(): { "failed": {
                "error": "Azure did not answer.", "since": "2026-12-18T09:00:00.000Z", "at": "2026-12-18T09:00:00.000Z"
            }}}
        }),
    )
    .await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    assert!(w.fake.metric_queries.lock().is_empty());
    assert!(w.fake.batches.lock().is_empty());
    // It is still kept as a resource; what was said of its metrics says nothing more.
    assert!(w.resources().await?.iter().any(|resource| resource.0 == VM));
    assert_eq!(pulled.state["azureMetricStatus"], json!({}));
    Ok(())
}

/// The resource an app is tied to.
async fn tied_to(pool: &PgPool, app_id: Uuid) -> Result<Option<Uuid>, AnyError> {
    Ok(
        sqlx::query_scalar(r#"SELECT "platformCloudResourceId" FROM "CloudApp" WHERE "_id" = $1"#)
            .bind(app_id)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn an_app_is_tied_to_the_site_a_read_lists_and_let_go_once_it_is_gone() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.site.lock() = true;
    // An App Service app whose telemetry names its site by the site's own ID.
    let environment_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" (
               "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind"
           ) VALUES (1, $1, 'shop', $2, 'shop', 'environment') RETURNING "_id""#,
    )
    .bind(w.project_id)
    .bind(format!("shop-{}", w.project_id.simple()))
    .fetch_one(&w.pool)
    .await?;
    let app_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudApp" (
               "version", "projectId", "cloudResourceId", "name", "appKey", "cloudPlatform",
               "providerResourceId", "lastSeenAt"
           ) VALUES (1, $1, $2, 'checkout', 'checkout', 'azure_app_service', $3, NOW())
           RETURNING "_id""#,
    )
    .bind(w.project_id)
    .bind(environment_id)
    .bind(SITE.to_lowercase())
    .fetch_one(&w.pool)
    .await?;

    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let site_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "providerResourceId" = $3"#,
    )
    .bind(w.project_id)
    .bind(w.connection_id)
    .bind(SITE)
    .fetch_optional(&w.pool)
    .await?;
    assert!(site_id.is_some(), "{:?}", w.resources().await?);
    assert_eq!(tied_to(&w.pool, app_id).await?, site_id);

    // Past the hour the subscription is listed again without the site: it is archived, and
    // its app runs as no resource the connection reads.
    *w.fake.site.lock() = false;
    let pulled = w.read(now + Duration::minutes(75)).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    assert!(w
        .resources()
        .await?
        .iter()
        .any(|resource| resource.0 == SITE && resource.5));
    assert_eq!(tied_to(&w.pool, app_id).await?, None);
    Ok(())
}

/// The connection's added metrics, as the resource's page keeps them.
async fn set_added(w: &World, metrics: Value) -> TestResult {
    sqlx::query(r#"UPDATE "CloudConnection" SET "addedMetrics" = $2 WHERE "_id" = $1"#)
        .bind(w.connection_id)
        .bind(json!({ "metrics": metrics }))
        .execute(&w.pool)
        .await?;
    Ok(())
}

fn data_disk_addition(scope: &str, extra: Value) -> Value {
    let mut addition = json!({
        "key": format!("{scope}|microsoft.compute/virtualmachines|||data disk read bytes/sec"),
        "provider": "azure", "scope": scope, "resourceType": "Microsoft.Compute/virtualMachines",
        "name": "Data Disk Read Bytes/sec", "aggregation": "Average", "grain": "PT1M",
        "unit": "BytesPerSecond", "addedAt": "2026-12-18T09:00:00.000Z"
    });
    if let (Some(addition), Some(extra)) = (addition.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            addition.insert(key.clone(), value.clone());
        }
    }
    addition
}

/// The metric names each single call of the machines asked, sorted: calls are made at once.
fn names_asked(w: &World) -> Vec<String> {
    let mut names: Vec<String> = w
        .fake
        .metric_queries
        .lock()
        .iter()
        .map(|query| query_value(query, "metricnames"))
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_metric_added_for_every_machine_rides_in_its_call_and_is_stored_as_the_receiver_names_it(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    set_added(&w, json!([data_disk_addition("type", json!({}))])).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // Served with the CPU's aggregation, it shares the CPU's call: no call more.
    assert_eq!(
        names_asked(&w),
        vec![
            "Network In Total".to_string(),
            "Percentage CPU,Data Disk Read Bytes/sec".to_string()
        ]
    );
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_data_disk_read_bytes/sec_average"),
        vec![(VM.to_string(), 12.5), (VM.to_string(), 40.0)]
    );
    // Kept as an addition of the type's selection, read again once the additions change.
    let kept = &pulled.state["azureMetricDefinitions"]["microsoft.compute/virtualmachines"];
    assert_eq!(
        kept["metrics"][2]["name"], "Data Disk Read Bytes/sec",
        "{kept}"
    );
    assert_eq!(kept["metrics"][2]["added"], true, "{kept}");
    Ok(())
}

#[tokio::test]
async fn a_metric_added_for_one_machine_is_asked_of_that_machine_alone() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.third_vm.lock() = true;
    set_added(
        &w,
        json!([data_disk_addition(
            "resource",
            json!({ "cloudResourceId": "c1d2e3f4-0000-4000-8000-000000000001", "azureResourceId": VM })
        )]),
    )
    .await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // The first machine's CPU call carries it, alone of the two: no batch holds them both. Their
    // network call is the same, and is batched.
    let singles = w.fake.metric_queries.lock().clone();
    let first: Vec<String> = singles
        .iter()
        .filter(|query| query.contains("Data+Disk") || query.contains("Data%20Disk"))
        .map(|query| query_value(query, "metricnames"))
        .collect();
    assert_eq!(
        first,
        vec!["Percentage CPU,Data Disk Read Bytes/sec".to_string()]
    );
    let batches = w.fake.batches.lock().clone();
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert_eq!(
        query_value(&batches[0].1, "metricnames"),
        "Network In Total"
    );
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_data_disk_read_bytes/sec_average")
            .iter()
            .map(|(arm_id, _)| arm_id.as_str())
            .collect::<Vec<_>>(),
        vec![VM, VM]
    );
    Ok(())
}

#[tokio::test]
async fn a_split_addition_is_read_in_a_call_of_its_own_a_series_per_value_stored_with_it(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    set_added(
        &w,
        json!([data_disk_addition("type", json!({ "splitBy": "LUN" }))]),
    )
    .await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // The key metrics' calls as they were, and one more for the split.
    let queries = w.fake.metric_queries.lock().clone();
    assert_eq!(
        names_asked(&w),
        vec![
            "Data Disk Read Bytes/sec".to_string(),
            "Network In Total".to_string(),
            "Percentage CPU".to_string()
        ]
    );
    let Some(split) = queries
        .iter()
        .find(|query| query_value(query, "metricnames") == "Data Disk Read Bytes/sec")
    else {
        return Ok(());
    };
    assert_eq!(query_value(split, "%24filter"), "LUN eq '*'");
    assert_eq!(query_value(split, "top"), "10");
    assert_eq!(query_value(split, "orderby"), "average desc");
    assert_eq!(query_value(split, "ValidateDimensions"), "false");
    assert_eq!(query_value(split, "aggregation"), "Average");
    assert!(queries
        .iter()
        .filter(|query| !std::ptr::eq(*query, split))
        .all(|query| query_value(query, "%24filter").is_empty()));
    // A series per value, each with its value as the receiver files it.
    let imported = w.ingest.imported.lock().clone();
    let mut values: Vec<String> = Vec::new();
    for payload in &imported {
        for resource in payload["resourceMetrics"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            for entry in resource["scopeMetrics"][0]["metrics"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                if entry["name"] != "azure_data_disk_read_bytes/sec_average" {
                    continue;
                }
                for point in entry["gauge"]["dataPoints"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                {
                    if let Some(value) = point["attributes"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        .iter()
                        .find(|attribute| attribute["key"] == "metadata_lun")
                        .and_then(|attribute| attribute["value"]["stringValue"].as_str())
                    {
                        values.push(value.to_string());
                    }
                }
            }
        }
    }
    assert_eq!(values, vec!["0".to_string(), "1".to_string()]);
    // A split stopped at its cap says nothing of queues unread.
    assert!(
        !warnings_of(&pulled)
            .iter()
            .any(|warning| warning.contains("or more queues")),
        "{}",
        pulled.summary
    );
    Ok(())
}

/// A Metrics monitor of the project whose one query reads `metric_name` of what `attributes`
/// match, as the monitor form stores it.
async fn add_metrics_monitor(w: &World, metric_name: &str, attributes: Value) -> TestResult {
    let status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', $2, '#10b981', 1, TRUE) RETURNING _id"#,
    )
    .bind(w.project_id)
    .bind(format!("operational-{}", Uuid::new_v4().simple()))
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
                                        "aggegationType": "Avg",
                                    },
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
           VALUES (1, $1, 'Orders latency', $2, 'Metrics', $3, $4)"#,
    )
    .bind(w.project_id)
    .bind(format!("orders-{}", Uuid::new_v4().simple()))
    .bind(status_id)
    .bind(steps)
    .execute(&w.pool)
    .await?;
    Ok(())
}

/// The metric names each call of the Cosmos DB account asked, each with its aggregation.
fn cosmos_asked(w: &World) -> Vec<(String, String)> {
    let mut asked: Vec<(String, String)> = w
        .fake
        .cosmos_queries
        .lock()
        .iter()
        .map(|query| {
            (
                query_value(query, "metricnames"),
                query_value(query, "aggregation"),
            )
        })
        .collect();
    asked.sort();
    asked
}

#[tokio::test]
async fn a_monitor_still_on_cosmos_db_s_server_side_latency_keeps_it_read_of_its_account(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.cosmos.lock() = true;
    // The account reported neither latency that replaces it, so the move left the monitor on
    // it: the read keeps reading it, of that account alone, as the read wrote it before.
    add_metrics_monitor(
        &w,
        "azure_serversidelatency_average",
        json!({ "azuremonitor.resource_id": COSMOS }),
    )
    .await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // Read with the account's other latency of the same aggregation, in one call.
    let asked = cosmos_asked(&w);
    assert!(
        asked
            .iter()
            .any(|(names, aggregation)| aggregation == "Average"
                && names.split(',').any(|name| name == "ServerSideLatency")),
        "{asked:?}"
    );
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_serversidelatency_average"),
        vec![(COSMOS.to_string(), 8.0), (COSMOS.to_string(), 9.0)]
    );
    // Never kept on the connection as a person's addition.
    let added: Option<Value> =
        sqlx::query_scalar(r#"SELECT "addedMetrics" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(w.connection_id)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(added, None);
    Ok(())
}

#[tokio::test]
async fn a_monitor_on_what_replaces_server_side_latency_has_nothing_more_read() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.cosmos.lock() = true;
    add_metrics_monitor(
        &w,
        "azure_serversidelatencydirect_average",
        json!({ "azuremonitor.resource_id": COSMOS }),
    )
    .await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let asked = cosmos_asked(&w);
    assert!(!asked.is_empty(), "the account's key metrics are read");
    assert!(
        asked
            .iter()
            .all(|(names, _)| !names.split(',').any(|name| name == "ServerSideLatency")),
        "{asked:?}"
    );
    Ok(())
}

/// The connection streams, and its event hubs last delivered the subscription's machines'
/// metrics at `last_at`; its own reads write them when `own_reads` says so.
async fn streams_machines(w: &World, last_at: DateTime<Utc>, own_reads: Value) -> TestResult {
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "streamKeyCreatedAt" = $2, "streamSummary" = $3
           WHERE "_id" = $1"#,
    )
    .bind(w.connection_id)
    .bind(last_at - Duration::days(1))
    .bind(json!({
        "metricSources": [{
            "accountId": SUBSCRIPTION,
            "region": "westeurope",
            "namespaces": ["Microsoft.Compute/virtualMachines"],
            "lastAt": iso(last_at),
        }],
        "ownReads": own_reads,
    }))
    .execute(&w.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn what_the_subscription_s_event_hubs_delivered_lately_is_left_to_the_stream() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool.clone(), now).await?;
    streams_machines(&w, now - Duration::minutes(1), json!([])).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let imported = w.ingest.imported.lock().clone();
    // The CPU a diagnostic setting exports is the stream's to write; the network totals it
    // cannot export are still the read's.
    assert_eq!(points_of(&imported, "azure_percentage_cpu_average"), vec![]);
    assert_eq!(
        points_of(&imported, "azure_network_in_total_total"),
        vec![(VM.to_string(), 12.5), (VM.to_string(), 40.0)]
    );
    assert_eq!(pulled.summary["pointsWritten"], 2, "{}", pulled.summary);
    // The machine's readings are still read from what the read read.
    let readings: Option<Value> = sqlx::query_scalar(
        r#"SELECT "cloudReadings" FROM "CloudResource" WHERE "projectId" = $1 AND "providerResourceId" = $2"#,
    )
    .bind(w.project_id)
    .bind(VM)
    .fetch_one(&w.pool)
    .await?;
    let readings = readings.unwrap_or(Value::Null);
    assert!(
        readings.as_object().is_some_and(|readings| readings
            .keys()
            .any(|key| key.contains("percentage cpu") || key.contains("percentage_cpu"))),
        "{readings}"
    );

    // A stream quiet for a quarter of an hour writes nothing: the read writes everything again.
    let quiet = world(pool.clone(), now).await?;
    streams_machines(&quiet, now - Duration::minutes(16), json!([])).await?;
    let pulled = quiet.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let imported = quiet.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_percentage_cpu_average"),
        vec![(VM.to_string(), 12.5), (VM.to_string(), 40.0)]
    );
    assert_eq!(pulled.summary["pointsWritten"], 4, "{}", pulled.summary);

    // The region's event hub is far behind since a time between the two points: the read writes
    // what was measured from then on.
    let behind = world(pool, now).await?;
    let since = json!([{ "region": "westeurope", "from": "2026-12-18T09:00:30.000Z" }]);
    streams_machines(&behind, now - Duration::minutes(1), since).await?;
    let pulled = behind.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let imported = behind.ingest.imported.lock().clone();
    assert_eq!(
        points_of(&imported, "azure_percentage_cpu_average"),
        vec![(VM.to_string(), 40.0)]
    );
    assert_eq!(pulled.summary["pointsWritten"], 3, "{}", pulled.summary);
    Ok(())
}
