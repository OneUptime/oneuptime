//! Live PostgreSQL + ClickHouse tests of what a cloud connection's read (`CloudConnection:Read`)
//! reads of its accounts' costs (#14468), against a fake cloud, as Node's
//! `CloudConnectionLanes.runCosts` read them:
//! - an AWS account's costs come from Cost Explorer on each basis: kept in `CloudCostV1`,
//!   summed up on the account (`costSummary`), and the project's budgets are checked against
//!   them. A read within twelve hours leaves them alone; a refused credential fails the read
//!   and keeps what was read before;
//! - a Google Cloud project's costs come from its billing export to BigQuery, with its labels;
//! - an Azure subscription's costs come from Cost Management - amortized at every read, actual
//!   once a day - each cost given its resource's Region; a subscription Cost Management's limits
//!   put off is queued, says when it is read, and is read then.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration, NaiveDate, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{testing::fresh_clickhouse, ClickHouseClient};
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_costs::azure_pacing::forget_pacers;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;
/// What a test reads of a savings change after the bill: its resource, its measurement, and its
/// daily cost before and after with the monthly saving it made.
type Measured = (String, String, Option<f64>, Option<f64>, Option<f64>);

const SECRET: &str = "cloud-costs-test-secret";
const AWS_ACCOUNT: &str = "123456789012";
const GCP_PROJECT: &str = "office-dev-1";
const SUBSCRIPTION: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const SUBSCRIPTION_B: &str = "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d";
const VM: &str = "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourcegroups/web/providers/microsoft.compute/virtualmachines/web-01";
const BILLING_EXPORT: &str = "billing-admin.billing.gcp_billing_export_v1_0A1B2C_3D4E5F_6A7B8C";

// ---------------------------------------------------------------------------------------
// The fake cloud
// ---------------------------------------------------------------------------------------

/// A request the fake cloud was sent.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    /// The AWS JSON API operation (`x-amz-target`).
    target: String,
    body: String,
}

/// One group of one day, as Cost Explorer answers it.
#[derive(Debug, Clone)]
struct AwsCost {
    day: String,
    service: &'static str,
    region: &'static str,
    billed: f64,
    amortized: f64,
    net: f64,
}

/// One day's cost of one resource, the same on every basis, as Cost Explorer answers it.
#[derive(Debug, Clone)]
struct AwsResourceCost {
    day: String,
    service: &'static str,
    resource: &'static str,
    amount: f64,
}

#[derive(Default)]
struct FakeCloud {
    seen: Mutex<Vec<Seen>>,
    aws_costs: Mutex<Vec<AwsCost>>,
    /// Costs per resource; `None` while resource-level data is not turned on.
    aws_resource_costs: Mutex<Option<Vec<AwsResourceCost>>>,
    /// Cost Explorer refuses the credential.
    refuse_costs: Mutex<bool>,
    /// The billing export's rows, each as its cells.
    gcp_rows: Mutex<Vec<Vec<String>>>,
    /// Cost Management's costs.
    azure_costs: Mutex<Vec<AzureCost>>,
    /// Subscriptions whose own request limit is spent: answered 429 for 50 minutes.
    azure_limited: Mutex<Vec<String>>,
}

/// One day's cost of one resource and service of a subscription, in one dataset.
#[derive(Debug, Clone)]
struct AzureCost {
    subscription: &'static str,
    /// `AmortizedCost` or `ActualCost`.
    kind: &'static str,
    day: NaiveDate,
    resource: &'static str,
    service: &'static str,
    cost: f64,
}

impl FakeCloud {
    /// The Cost Explorer requests, in order, as their JSON bodies.
    fn cost_requests(&self) -> Vec<Value> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.target == "AWSInsightsIndexService.GetCostAndUsage")
            .filter_map(|seen| serde_json::from_str(&seen.body).ok())
            .collect()
    }

    /// The requests for costs per resource, as their JSON bodies.
    fn resource_cost_requests(&self) -> Vec<Value> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.target == "AWSInsightsIndexService.GetCostAndUsageWithResources")
            .filter_map(|seen| serde_json::from_str(&seen.body).ok())
            .collect()
    }

    /// The Cost Management queries of a subscription, as their JSON bodies.
    fn cost_queries(&self, subscription: &str) -> Vec<Value> {
        let path =
            format!("/azure/subscriptions/{subscription}/providers/Microsoft.CostManagement/query");
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path == path)
            .filter_map(|seen| serde_json::from_str(&seen.body).ok())
            .collect()
    }

    /// The billing export queries, as their JSON bodies.
    fn export_queries(&self) -> Vec<Value> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path.starts_with("/gcp-bigquery/"))
            .filter_map(|seen| serde_json::from_str(&seen.body).ok())
            .collect()
    }
}

fn xml(body: String) -> Response {
    (StatusCode::OK, [("content-type", "text/xml")], body).into_response()
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// Cost Explorer's answer to `GetCostAndUsage`: each day's groups by service and Region, with
/// the metrics the request asked for.
fn cost_and_usage(costs: &[AwsCost], request: &Value) -> Value {
    let metrics: Vec<String> = request["Metrics"]
        .as_array()
        .map(|metrics| {
            metrics
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut days: Vec<String> = costs.iter().map(|cost| cost.day.clone()).collect();
    days.sort();
    days.dedup();
    let results: Vec<Value> = days
        .iter()
        .map(|day| {
            let groups: Vec<Value> = costs
                .iter()
                .filter(|cost| &cost.day == day)
                .map(|cost| {
                    let mut figures = serde_json::Map::new();
                    for metric in &metrics {
                        let amount = match metric.as_str() {
                            "UnblendedCost" => cost.billed,
                            "AmortizedCost" => cost.amortized,
                            _ => cost.net,
                        };
                        figures.insert(
                            metric.clone(),
                            json!({"Amount": amount.to_string(), "Unit": "USD"}),
                        );
                    }
                    json!({"Keys": [cost.service, cost.region], "Metrics": figures})
                })
                .collect();
            json!({"TimePeriod": {"Start": day, "End": day}, "Groups": groups, "Estimated": false})
        })
        .collect();
    json!({ "ResultsByTime": results })
}

async fn handle(
    State(fake): State<Arc<FakeCloud>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let target = headers
        .get("x-amz-target")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body = String::from_utf8_lossy(&body).to_string();
    fake.seen.lock().push(Seen {
        path: path.clone(),
        target: target.clone(),
        body: body.clone(),
    });
    // The connection's sign-in (the live client, at its probe address).
    if path == "/probe" {
        return xml(format!(
            "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::{AWS_ACCOUNT}:user/reader</Arn><UserId>AIDAREADER</UserId><Account>{AWS_ACCOUNT}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"
        ));
    }
    if path == "/probe/token" || path.ends_with("/oauth2/v2.0/token") || path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({"access_token": "fake-token", "token_type": "Bearer", "expires_in": 3600}),
        );
    }
    if path.starts_with("/probe/v3/projects/") {
        return json_response(
            StatusCode::OK,
            json!({"metricDescriptors": [{"type": "compute.googleapis.com/instance/cpu/utilization"}]}),
        );
    }
    if path == "/probe/subscriptions" && method == Method::GET {
        return json_response(
            StatusCode::OK,
            json!({"value": [
                {"subscriptionId": SUBSCRIPTION, "displayName": "Production", "state": "Enabled"},
                {"subscriptionId": SUBSCRIPTION_B, "displayName": "Data", "state": "Enabled"},
            ]}),
        );
    }
    if path.starts_with("/probe/subscriptions/") {
        return json_response(
            StatusCode::OK,
            json!({"value": [{"id": "/subscriptions/x/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01", "type": "Microsoft.Compute/virtualMachines", "location": "westeurope"}]}),
        );
    }
    // Cost Explorer.
    if path.starts_with("/aws/ce/") && target == "AWSInsightsIndexService.GetCostAndUsage" {
        if *fake.refuse_costs.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"__type": "UnrecognizedClientException", "message": "The security token included in the request is invalid."}),
            );
        }
        let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        return json_response(
            StatusCode::OK,
            cost_and_usage(&fake.aws_costs.lock(), &request),
        );
    }
    if path.starts_with("/aws/ce/")
        && target == "AWSInsightsIndexService.GetCostAndUsageWithResources"
    {
        let Some(costs) = fake.aws_resource_costs.lock().clone() else {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"__type": "DataUnavailableException", "Message": "Resource-level data is not available."}),
            );
        };
        let results: Vec<Value> = costs
            .iter()
            .map(|cost| {
                let figure = json!({"Amount": cost.amount.to_string(), "Unit": "USD"});
                json!({
                    "TimePeriod": {"Start": cost.day, "End": cost.day},
                    "Groups": [{
                        "Keys": [cost.service, cost.resource],
                        "Metrics": {"UnblendedCost": figure, "AmortizedCost": figure, "NetAmortizedCost": figure},
                    }],
                })
            })
            .collect();
        return json_response(StatusCode::OK, json!({ "ResultsByTime": results }));
    }
    // BigQuery's billing export.
    if path == format!("/gcp-bigquery/projects/{GCP_PROJECT}/queries") && method == Method::POST {
        let rows: Vec<Value> = fake
            .gcp_rows
            .lock()
            .iter()
            .map(|cells| json!({"f": cells.iter().map(|cell| json!({"v": cell})).collect::<Vec<_>>()}))
            .collect();
        return json_response(
            StatusCode::OK,
            json!({
                "jobComplete": true,
                "jobReference": {"projectId": GCP_PROJECT, "jobId": "job-1", "location": "US"},
                "rows": rows,
                "totalRows": rows.len().to_string(),
            }),
        );
    }
    // Azure Cost Management.
    if let Some(rest) = path.strip_prefix("/azure/subscriptions/") {
        let subscription = rest.split('/').next().unwrap_or_default().to_string();
        if fake.azure_limited.lock().contains(&subscription) {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(
                    "x-ms-ratelimit-microsoft.costmanagement-entity-retry-after",
                    "3000",
                )],
                axum::Json(json!({"error": {"code": "429", "message": "Too many requests."}})),
            )
                .into_response();
        }
        let request: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let kind = request["type"].as_str().unwrap_or_default().to_string();
        let day_of =
            |text: &str| NaiveDate::parse_from_str(text.get(0..10).unwrap_or(""), "%Y-%m-%d").ok();
        let from = request["timePeriod"]["from"].as_str().and_then(day_of);
        let to = request["timePeriod"]["to"].as_str().and_then(day_of);
        let rows: Vec<Value> = fake
            .azure_costs
            .lock()
            .iter()
            .filter(|cost| cost.subscription == subscription && cost.kind == kind)
            .filter(|cost| {
                from.is_some_and(|from| cost.day >= from) && to.is_some_and(|to| cost.day <= to)
            })
            .map(|cost| {
                let usage: i64 = cost.day.format("%Y%m%d").to_string().parse().unwrap_or(0);
                json!([
                    cost.cost,
                    cost.cost,
                    usage,
                    cost.resource,
                    cost.service,
                    "USD"
                ])
            })
            .collect();
        return (
            StatusCode::OK,
            [("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "1")],
            axum::Json(json!({"properties": {
                "columns": [
                    {"name": "Cost", "type": "Number"},
                    {"name": "CostUSD", "type": "Number"},
                    {"name": "UsageDate", "type": "Number"},
                    {"name": "ResourceId", "type": "String"},
                    {"name": "ServiceName", "type": "String"},
                    {"name": "Currency", "type": "String"},
                ],
                "rows": rows,
                "nextLink": null,
            }})),
        )
            .into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn start_fake_cloud() -> Result<(Arc<FakeCloud>, String), AnyError> {
    let fake = Arc::new(FakeCloud::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, format!("http://{address}")))
}

// ---------------------------------------------------------------------------------------
// The world: a project, its connection, its budget
// ---------------------------------------------------------------------------------------

/// The stores a read is given, with the hooks a budget's alerts are raised through.
async fn deps_for(pool: &PgPool, clickhouse: ClickHouseClient) -> Result<ExecutorDeps, AnyError> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    Ok(
        ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone())
            .with_pubsub(cache)
            .with_clickhouse(clickhouse),
    )
}

struct World {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    fake: Arc<FakeCloud>,
    costs: CloudReading,
    probe: String,
    project_id: Uuid,
}

async fn world(pool: PgPool, clickhouse: ClickHouseClient) -> Result<World, AnyError> {
    let (fake, base) = start_fake_cloud().await?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Costs', $2)"#,
    )
    .bind(project_id)
    .bind(format!("costs-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let deps = deps_for(&pool, clickhouse.clone()).await?;
    let costs = CloudReading {
        deps,
        clouds: Ok(Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIASERVER".to_string(),
                secret_access_key: "server-secret".to_string(),
                session_token: None,
            },
        )?),
        base_url: "https://oneuptime.example.com".to_string(),
    };
    Ok(World {
        pool,
        clickhouse,
        fake,
        costs,
        probe: format!("{base}/probe"),
        project_id,
    })
}

/// What a read wrote on its connection.
#[derive(Debug)]
struct Pulled {
    last_error: Option<String>,
    last_successful_pull_at: Option<DateTime<Utc>>,
    summary: Value,
    state: Value,
}

impl World {
    async fn connection(
        &self,
        provider: &str,
        config: Value,
        secrets: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
                   "config", "secrets", "isEnabled")
               VALUES ($1, 1, $2, $3, $3, $4, $5, TRUE)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The connection read as the worker reads it, at `now`.
    async fn read(&self, connection_id: Uuid, now: DateTime<Utc>) -> Result<Pulled, AnyError> {
        let ran = read_single_cloud_connection(
            &self.pool,
            connection_id,
            SECRET,
            Some(&self.probe),
            Some(&self.costs),
            now,
        )
        .await?;
        assert!(ran, "the connection is read");
        let row = sqlx::query(
            r#"SELECT "lastError", "lastSuccessfulPullAt", "lastPullResult", "pullState"
               FROM "CloudConnection" WHERE "_id" = $1"#,
        )
        .bind(connection_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(Pulled {
            last_error: row.try_get("lastError")?,
            last_successful_pull_at: row.try_get("lastSuccessfulPullAt")?,
            summary: row
                .try_get::<Option<Value>, _>("lastPullResult")?
                .unwrap_or(Value::Null),
            state: row
                .try_get::<Option<Value>, _>("pullState")?
                .unwrap_or(Value::Null),
        })
    }

    /// An account's row: its id and its summary of costs.
    async fn account(&self, provider: &str, account_id: &str) -> Result<(Uuid, Value), AnyError> {
        let row = sqlx::query(
            r#"SELECT "_id", "costSummary" FROM "CloudAccount"
               WHERE "projectId" = $1 AND "provider" = $2 AND lower("accountId") = lower($3)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(provider)
        .bind(account_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((
            row.try_get("_id")?,
            row.try_get::<Option<Value>, _>("costSummary")?
                .unwrap_or(Value::Null),
        ))
    }

    /// The costs kept of an account, summed by service and Region: billed, amortized, net.
    async fn kept(&self, cloud_account_id: Uuid) -> Result<Vec<Value>, AnyError> {
        let sql = format!(
            "SELECT service, region, toString(toDate(day)) AS day, sum(cost) AS billed, \
             sum(amortizedCost) AS amortized, sum(netCost) AS net, any(tags) AS tags \
             FROM CloudCostV1 WHERE projectId = '{}' AND cloudAccountId = '{cloud_account_id}' \
             GROUP BY service, region, day ORDER BY day, service",
            self.project_id
        );
        Ok(self.clickhouse.query_json_rows(&sql).await?)
    }

    /// What an account's costs were billed to, over every day: a resource's id, or nothing.
    async fn billed_to(&self, cloud_account_id: Uuid) -> Result<Vec<(String, f64)>, AnyError> {
        let sql = format!(
            "SELECT resourceId, sum(cost) AS billed FROM CloudCostV1 \
             WHERE projectId = '{}' AND cloudAccountId = '{cloud_account_id}' \
             GROUP BY resourceId HAVING abs(billed) > 0.000001 ORDER BY resourceId",
            self.project_id
        );
        let rows: Vec<Value> = self.clickhouse.query_json_rows(&sql).await?;
        Ok(rows
            .iter()
            .map(|row| {
                let id = row["resourceId"].as_str().unwrap_or_default().to_string();
                (id, (number(&row["billed"]) * 1e6).round() / 1e6)
            })
            .collect())
    }

    async fn budget(&self, amount: f64) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudBudget" ("_id", "version", "projectId", "name", "isEnabled",
                   "scope", "monthlyAmount", "currency", "period", "fiscalYearStartMonth",
                   "alertThresholds", "alertOnProjection", "alertOnAnomaly")
               VALUES ($1, 1, $2, 'Every account', TRUE, 'allAccounts', $3::float8::numeric,
                       'USD', 'month', 1, '80,100', FALSE, FALSE)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(amount)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn spent_this_month(&self, budget_id: Uuid) -> Result<Option<f64>, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "spentThisMonth"::float8 FROM "CloudBudget" WHERE "_id" = $1"#,
        )
        .bind(budget_id)
        .fetch_one(&self.pool)
        .await?)
    }
}

fn day_of(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => text.parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

fn close(value: &Value, expected: f64) -> bool {
    (number(value) - expected).abs() < 1e-6
}

/// The first of the month before `today`'s.
fn first_of_last_month(today: NaiveDate) -> NaiveDate {
    let first = today.with_day(1).unwrap_or(today);
    (first - Duration::days(1)).with_day(1).unwrap_or(first)
}

/// The first of the month two before `today`'s: where a first read of costs starts.
fn first_read_start(today: NaiveDate) -> NaiveDate {
    let last = first_of_last_month(today);
    first_of_last_month(last + Duration::days(1))
}

// ---------------------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------------------

/// An AWS account's first read of costs: Cost Explorer is asked for every day since the start
/// of the month before last, on each basis - charges without credits and refunds, and the net
/// cost - and each day's cost by service and Region is kept. The account gets its row and its
/// summary, the read state says when the costs were read, and the project's budget counts
/// this month's costs. A read an hour later does not ask again. A refused credential fails the
/// read, and what was read before stays.
#[tokio::test]
async fn an_aws_accounts_costs_are_read_kept_and_counted_by_its_budgets() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let last_month = first_of_last_month(today);
    *w.fake.aws_costs.lock() = vec![
        AwsCost {
            day: day_of(last_month),
            service: "Amazon Elastic Compute Cloud - Compute",
            region: "us-east-1",
            billed: 40.0,
            amortized: 38.0,
            net: 36.0,
        },
        AwsCost {
            day: day_of(today),
            service: "Amazon Elastic Compute Cloud - Compute",
            region: "us-east-1",
            billed: 12.5,
            amortized: 11.0,
            net: 10.0,
        },
        AwsCost {
            day: day_of(today),
            service: "Amazon Simple Storage Service",
            region: "global",
            billed: 2.25,
            amortized: 2.25,
            net: 2.0,
        },
    ];
    let budget = w.budget(1_000_000.0).await?;
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;

    let first = w.read(connection, now).await?;
    assert_eq!(first.last_error, None);
    assert_eq!(first.summary["status"], "success", "{}", first.summary);
    assert_eq!(first.summary["accounts"], json!([AWS_ACCOUNT]));
    assert_eq!(first.summary["warnings"], json!([]));
    assert_eq!(first.state["costsReadAt"], json!(iso(now)));
    assert_eq!(first.state["costsVersion"], json!(4));
    assert_eq!(first.state["accounts"], json!([AWS_ACCOUNT]));

    // Asked over the first read's days: billed and amortized without credits, then net.
    let asked = w.fake.cost_requests();
    assert_eq!(asked.len(), 2, "{asked:?}");
    let window =
        json!({"Start": day_of(first_read_start(today)), "End": day_of(today + Duration::days(1))});
    assert_eq!(asked[0]["TimePeriod"], window);
    assert_eq!(
        asked[0]["Metrics"],
        json!(["UnblendedCost", "AmortizedCost"])
    );
    assert_eq!(
        asked[0]["Filter"],
        json!({"Not": {"Dimensions": {"Key": "RECORD_TYPE", "Values": ["Credit", "Refund"]}}})
    );
    assert_eq!(asked[0]["Granularity"], "DAILY");
    assert_eq!(
        asked[0]["GroupBy"],
        json!([{"Type": "DIMENSION", "Key": "SERVICE"}, {"Type": "DIMENSION", "Key": "REGION"}])
    );
    assert_eq!(asked[1]["TimePeriod"], window);
    assert_eq!(asked[1]["Metrics"], json!(["NetAmortizedCost"]));
    assert!(
        asked[1].get("Filter").is_none(),
        "the net cost keeps its credits"
    );

    // Kept by day, service and Region, on each basis; a global service has no Region.
    let (account_id, summary) = w.account("aws", AWS_ACCOUNT).await?;
    let kept = w.kept(account_id).await?;
    assert_eq!(kept.len(), 3, "{kept:?}");
    assert_eq!(kept[0]["day"], json!(day_of(last_month)));
    assert_eq!(kept[0]["service"], "Amazon Elastic Compute Cloud - Compute");
    assert_eq!(kept[0]["region"], "us-east-1");
    assert!(close(&kept[0]["billed"], 40.0), "{kept:?}");
    assert!(close(&kept[0]["amortized"], 38.0), "{kept:?}");
    assert!(close(&kept[0]["net"], 36.0), "{kept:?}");
    let storage = kept
        .iter()
        .find(|row| row["service"] == "Amazon Simple Storage Service")
        .ok_or("the storage costs are kept")?;
    assert_eq!(storage["region"], "");
    assert!(close(&storage["billed"], 2.25), "{storage}");
    assert!(close(&storage["net"], 2.0), "{storage}");

    // The account's summary (billed), and the budget counting this month on the basis a
    // budget naming none watches: amortized.
    assert_eq!(summary["state"], "reading", "{summary}");
    assert_eq!(summary["currency"], "USD");
    assert!(close(&summary["monthToDate"], 14.75), "{summary}");
    assert!(close(&summary["lastMonth"], 40.0), "{summary}");
    assert_eq!(
        summary["topServices"][0]["service"],
        "Amazon Elastic Compute Cloud - Compute"
    );
    let spent = w
        .spent_this_month(budget)
        .await?
        .ok_or("the budget was checked")?;
    assert!((spent - 13.25).abs() < 1e-6, "spent {spent}");

    // An hour later the costs are not due: Cost Explorer is not asked again.
    let later = now + Duration::hours(1);
    let second = w.read(connection, later).await?;
    assert_eq!(second.summary["status"], "success");
    assert_eq!(w.fake.cost_requests().len(), 2);
    assert_eq!(second.state["costsReadAt"], json!(iso(now)));
    assert_eq!(w.kept(account_id).await?.len(), 3);

    // Thirteen hours on, the credential is refused: the read fails, and what was read stays.
    *w.fake.refuse_costs.lock() = true;
    let refused = w.read(connection, now + Duration::hours(13)).await?;
    assert_eq!(refused.summary["status"], "failed", "{}", refused.summary);
    assert_eq!(refused.summary["failureKind"], "authentication");
    assert_eq!(refused.summary["accounts"], json!([AWS_ACCOUNT]));
    let error = refused.last_error.ok_or("the read says why it failed")?;
    assert!(error.contains("UnrecognizedClientException"), "{error}");
    assert_eq!(
        refused
            .last_successful_pull_at
            .map(|at| at.timestamp_millis()),
        second
            .last_successful_pull_at
            .map(|at| at.timestamp_millis())
    );
    assert_eq!(refused.state["costsReadAt"], json!(iso(now)));
    assert_eq!(w.kept(account_id).await?.len(), 3);
    let (_, kept_summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert!(close(&kept_summary["monthToDate"], 14.75), "{kept_summary}");
    Ok(())
}

/// With Costs per resource on, what each resource cost is read once a day and laid over the
/// account's own figures: under the id OneUptime holds the resource by, the rest billed to
/// none, and both adding up to what the account cost. A day the next read does not cover keeps
/// its resources. Without resource-level data, the account says so and its costs are kept.
#[tokio::test]
async fn what_each_aws_resource_costs_is_laid_over_the_accounts_own_figures() -> TestResult {
    const EC2: &str = "Amazon Elastic Compute Cloud - Compute";
    const INSTANCE: &str = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc";
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let of_today = |billed: f64| AwsCost {
        day: day_of(today),
        service: EC2,
        region: "us-east-1",
        billed,
        amortized: billed,
        net: billed,
    };
    *w.fake.aws_costs.lock() = vec![of_today(10.0)];
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER", "resourceCosts": "on"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudConnectionId", "providerResourceId", "cloudRegion", "cloudAccountId")
           VALUES (1, $1, 'web', 'web', 'web', 'resource', $2, $3, 'us-east-1', $4)"#,
    )
    .bind(w.project_id)
    .bind(connection)
    .bind(INSTANCE)
    .bind(AWS_ACCOUNT)
    .execute(&w.pool)
    .await?;

    // Resource-level data is not turned on: the account's costs are kept, and it says so.
    let first = w.read(connection, now).await?;
    assert_eq!(first.last_error, None);
    let (account_id, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["resources"]["state"], "not-set-up", "{summary}");
    assert_eq!(
        w.billed_to(account_id).await?,
        [(String::new(), 10.0)],
        "{summary}"
    );
    assert!(first.state.get("resourceCostsReadAt").is_none());

    // Turned on: the next read of costs, half a day on, takes the 14 days Cost Explorer keeps.
    *w.fake.aws_resource_costs.lock() = Some(vec![
        AwsResourceCost {
            day: day_of(today),
            service: EC2,
            resource: "i-0abc",
            amount: 4.0,
        },
        AwsResourceCost {
            day: day_of(today),
            service: EC2,
            resource: "NoResourceId",
            amount: 6.0,
        },
    ]);
    let later = now + Duration::hours(13);
    let second = w.read(connection, later).await?;
    let asked = w.fake.resource_cost_requests();
    let last = asked.last().ok_or("the costs per resource are asked for")?;
    let end = later.date_naive() + Duration::days(1);
    assert_eq!(
        last["TimePeriod"],
        json!({"Start": day_of(end - Duration::days(14)), "End": day_of(end)})
    );
    assert_eq!(
        last["Filter"]["And"][0]["Dimensions"]["Values"],
        json!([EC2])
    );
    assert_eq!(second.state["resourceCostsReadAt"], json!(iso(later)));
    let (_, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["resources"], json!({"state": "reading"}));
    let split = [(String::new(), 6.0), (INSTANCE.to_string(), 4.0)];
    assert_eq!(w.billed_to(account_id).await?, split);

    // Half a day after that they are not due: what the day was split into stays, and the rest
    // takes what the account's own figure moved by.
    *w.fake.aws_costs.lock() = vec![of_today(12.0)];
    let third = w.read(connection, later + Duration::hours(13)).await?;
    assert_eq!(w.fake.resource_cost_requests().len(), asked.len());
    assert_eq!(third.state["resourceCostsReadAt"], json!(iso(later)));
    let (_, summary) = w.account("aws", AWS_ACCOUNT).await?;
    assert_eq!(summary["resources"], json!({"state": "reading"}));
    assert_eq!(
        w.billed_to(account_id).await?,
        [(String::new(), 8.0), (INSTANCE.to_string(), 4.0)]
    );
    Ok(())
}

/// A change made for a saving is proved by the bill. After a read of the costs, one whose
/// resource costs less is realised, with what it cost a day before and after; one whose
/// resource costs as much is not seen. The Savings page adds up only the first.
#[tokio::test]
async fn a_savings_change_is_proved_by_the_costs_read_after_it() -> TestResult {
    const EBS: &str = "EC2 - Other";
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    // vol-1 cost 3 a day until it was deleted six days ago; vol-2 costs 1 a day all along.
    let deleted = 6;
    let (mut account, mut resources) = (Vec::new(), Vec::new());
    for back in 0..14 {
        let day = day_of(today - Duration::days(back));
        let first = if back >= deleted { 3.0 } else { 0.0 };
        for (resource, amount) in [("vol-1", first), ("vol-2", 1.0)] {
            if amount > 0.0 {
                resources.push(AwsResourceCost {
                    day: day.clone(),
                    service: EBS,
                    resource,
                    amount,
                });
            }
        }
        account.push(AwsCost {
            day,
            service: EBS,
            region: "us-east-1",
            billed: first + 1.0,
            amortized: first + 1.0,
            net: first + 1.0,
        });
    }
    *w.fake.aws_costs.lock() = account;
    *w.fake.aws_resource_costs.lock() = Some(resources);
    let connection = w
        .connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER", "resourceCosts": "on"}),
            json!({"secretAccessKey": "reader-secret"}),
        )
        .await?;
    w.read(connection, now).await?;
    let (account_id, _) = w.account("aws", AWS_ACCOUNT).await?;
    for (resource, kind, promised) in [
        ("vol-1", "DeleteVolume", 90.0),
        ("vol-2", "ChangeVolumeType", 10.0),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction" ("_id", "version", "projectId", "cloudAccountId",
                   "provider", "kind", "status", "origin", "resourceId", "undo",
                   "monthlySavings", "currency", "measurement", "appliedAt")
               VALUES ($1, 1, $2, $3, 'aws', $4, 'Applied', 'Person', $5, 'Undoable',
                   $6::float8::numeric, 'USD', 'Measuring', $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(w.project_id)
        .bind(account_id)
        .bind(kind)
        .bind(resource)
        .bind(promised)
        .bind(now - Duration::days(deleted))
        .execute(&w.pool)
        .await?;
    }

    // The next read of costs reads both against the bill.
    let later = now + Duration::hours(13);
    w.read(connection, later).await?;
    let measured: Vec<Measured> = sqlx::query_as(
        r#"SELECT "resourceId", "measurement", "costBeforeDaily"::float8,
                  "costAfterDaily"::float8, "realisedMonthlySavings"::float8
           FROM "CloudSavingsAction" WHERE "projectId" = $1 ORDER BY "resourceId""#,
    )
    .bind(w.project_id)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        measured,
        [
            (
                "vol-1".to_string(),
                "Realised".to_string(),
                Some(3.0),
                Some(0.0),
                Some(91.31)
            ),
            (
                "vol-2".to_string(),
                "NotSeen".to_string(),
                Some(1.0),
                Some(1.0),
                Some(0.0)
            ),
        ]
    );
    Ok(())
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
        "project_id": GCP_PROJECT,
        "client_email": format!("costs@{GCP_PROJECT}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

/// A Google Cloud project's costs come from the billing export the connection names: one
/// query over the first read's days, run in the service account's own project, its rows kept
/// with their labels as tags.
#[tokio::test]
async fn google_clouds_billing_export_is_read_with_its_labels() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let cells =
        |day: &str, service: &str, billed: &str, amortized: &str, net: &str, labels: &str| {
            vec![
                day.to_string(),
                GCP_PROJECT.to_string(),
                service.to_string(),
                "us-central1".to_string(),
                String::new(),
                "USD".to_string(),
                billed.to_string(),
                labels.to_string(),
                amortized.to_string(),
                net.to_string(),
                billed.to_string(),
                amortized.to_string(),
                net.to_string(),
                "true".to_string(),
            ]
        };
    *w.fake.gcp_rows.lock() = vec![
        cells(
            &day_of(today),
            "Compute Engine",
            "21.5",
            "20",
            "19.5",
            r#"[{"key":"team","value":"web"}]"#,
        ),
        cells(&day_of(today), "Cloud Storage", "3", "3", "2.5", "[]"),
    ];
    let gcp = w
        .connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT, "billingExportTable": BILLING_EXPORT}),
            json!({"serviceAccountJson": service_account_json()?}),
        )
        .await?;

    let read = w.read(gcp, now).await?;
    assert_eq!(read.summary["status"], "success", "{}", read.summary);
    assert_eq!(read.summary["accounts"], json!([GCP_PROJECT]));
    assert_eq!(read.state["costsVersion"], json!(4));

    let queries = w.fake.export_queries();
    assert_eq!(queries.len(), 1, "{queries:?}");
    let query = queries[0]["query"].as_str().unwrap_or_default();
    assert!(
        query.contains(&format!("FROM `{BILLING_EXPORT}`")),
        "{query}"
    );
    assert_eq!(queries[0]["useLegacySql"], false);
    assert_eq!(
        queries[0]["queryParameters"],
        json!([
            {"name": "start", "parameterType": {"type": "STRING"}, "parameterValue": {"value": day_of(first_read_start(today))}},
            {"name": "end", "parameterType": {"type": "STRING"}, "parameterValue": {"value": day_of(today + Duration::days(1))}},
        ])
    );

    let (project_account, summary) = w.account("gcp", GCP_PROJECT).await?;
    let kept = w.kept(project_account).await?;
    assert_eq!(kept.len(), 2, "{kept:?}");
    let compute = kept
        .iter()
        .find(|row| row["service"] == "Compute Engine")
        .ok_or("Compute Engine's costs are kept")?;
    assert_eq!(compute["region"], "us-central1");
    assert!(close(&compute["billed"], 21.5), "{compute}");
    assert!(close(&compute["amortized"], 20.0), "{compute}");
    assert!(close(&compute["net"], 19.5), "{compute}");
    assert_eq!(compute["tags"], json!({"team": "web"}));
    assert_eq!(summary["state"], "reading", "{summary}");
    assert!(close(&summary["monthToDate"], 24.5), "{summary}");

    Ok(())
}

/// An Azure connection's subscriptions are read from Cost Management, one after another:
/// amortized cost and actual cost over the first read's days, each cost given its resource's
/// Region, kept on every basis. A subscription whose own request limit is spent is queued: its
/// summary says when it is read, and the read state keeps it pending. Thirteen hours on, the
/// first subscription's actual cost is not due (once a day) and only its amortized cost is
/// asked; the queued one is read then, whole.
#[tokio::test]
async fn azure_subscriptions_are_read_from_cost_management_at_the_pace_it_allows() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = world(pool, clickhouse).await?;
    let now = Utc::now();
    let today = now.date_naive();
    let last_month = first_of_last_month(today);
    *w.fake.azure_costs.lock() = vec![
        AzureCost {
            subscription: SUBSCRIPTION,
            kind: "ActualCost",
            day: today,
            resource: VM,
            service: "Virtual Machines",
            cost: 30.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION,
            kind: "AmortizedCost",
            day: today,
            resource: VM,
            service: "Virtual Machines",
            cost: 24.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION,
            kind: "AmortizedCost",
            day: last_month,
            resource: VM,
            service: "Virtual Machines",
            cost: 100.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION,
            kind: "ActualCost",
            day: last_month,
            resource: VM,
            service: "Virtual Machines",
            cost: 120.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION_B,
            kind: "AmortizedCost",
            day: today,
            resource: "/subscriptions/1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d/resourcegroups/data/providers/microsoft.sql/servers/db",
            service: "SQL Database",
            cost: 7.0,
        },
        AzureCost {
            subscription: SUBSCRIPTION_B,
            kind: "ActualCost",
            day: today,
            resource: "/subscriptions/1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d/resourcegroups/data/providers/microsoft.sql/servers/db",
            service: "SQL Database",
            cost: 8.0,
        },
    ];
    w.fake.azure_limited.lock().push(SUBSCRIPTION_B.to_string());
    let azure = w
        .connection(
            "azure",
            json!({
                "tenantId": "6f2b5c3a-1d4e-4f8a-9b7c-2e1d0a9b8c7d",
                "clientId": "2c1b0a9f-8e7d-4c6b-a5f4-e3d2c1b0a9f8",
            }),
            json!({"clientSecret": "app-secret"}),
        )
        .await?;
    // The VM as OneUptime holds it: its Region is the cost's.
    let resource_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion",
               "providerResourceId", "cloudConnectionId", "cloudResourceKind", "version")
           VALUES ($1, $2, 'web-01', $3, 'web-01', 'azure', 'Microsoft.Compute/virtualMachines', $5,
                   'westeurope', $4, $6, 'resource', 1)"#,
    )
    .bind(resource_id)
    .bind(w.project_id)
    .bind(format!("cr-{resource_id}"))
    .bind("/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01")
    .bind(SUBSCRIPTION)
    .bind(azure)
    .execute(&w.pool)
    .await?;

    let first = w.read(azure, now).await?;
    assert_eq!(first.summary["status"], "success", "{}", first.summary);
    assert_eq!(
        first.summary["accounts"],
        json!([SUBSCRIPTION, SUBSCRIPTION_B])
    );
    let warnings = first.summary["warnings"].to_string();
    assert!(
        warnings.contains("Azure Cost Management limits how fast a tenant's costs are read: 1 subscription's costs are read from"),
        "{warnings}"
    );

    // Both datasets over the first read's days, amortized first.
    let asked = w.fake.cost_queries(SUBSCRIPTION);
    assert_eq!(asked.len(), 2, "{asked:?}");
    let period = json!({
        "from": format!("{}T00:00:00Z", day_of(first_read_start(today))),
        "to": format!("{}T23:59:59Z", day_of(today)),
    });
    assert_eq!(asked[0]["type"], "AmortizedCost");
    assert_eq!(asked[1]["type"], "ActualCost");
    for query in &asked {
        assert_eq!(query["timePeriod"], period);
        assert_eq!(query["dataset"]["granularity"], "Daily");
        assert_eq!(
            query["dataset"]["grouping"],
            json!([{"type": "Dimension", "name": "ResourceId"}, {"type": "Dimension", "name": "ServiceName"}])
        );
    }

    // Billed from actual cost, amortized and net from amortized; the VM's Region.
    let (account, summary) = w.account("azure", SUBSCRIPTION).await?;
    let kept = w.kept(account).await?;
    assert_eq!(kept.len(), 2, "{kept:?}");
    let latest = kept
        .iter()
        .find(|row| row["day"] == json!(day_of(today)))
        .ok_or("today's cost is kept")?;
    assert_eq!(latest["region"], "westeurope");
    assert_eq!(latest["service"], "Virtual Machines");
    assert!(close(&latest["billed"], 30.0), "{latest}");
    assert!(close(&latest["amortized"], 24.0), "{latest}");
    assert!(close(&latest["net"], 24.0), "{latest}");
    assert_eq!(summary["state"], "reading", "{summary}");
    assert!(close(&summary["monthToDate"], 30.0), "{summary}");
    assert!(close(&summary["lastMonth"], 120.0), "{summary}");

    // The limited subscription waits its turn, and says when it is read.
    let (queued_account, queued) = w.account("azure", SUBSCRIPTION_B).await?;
    assert_eq!(queued["state"], "queued", "{queued}");
    let message = queued["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("Azure Cost Management limits how fast the tenant's costs are read: these are read from"),
        "{message}"
    );
    assert!(queued.get("nextReadAt").is_some(), "{queued}");
    assert!(w.kept(queued_account).await?.is_empty());
    assert_eq!(
        first.state["costsPending"]["accounts"],
        json!([SUBSCRIPTION_B.to_lowercase()])
    );
    assert!(first.state["azureActualCostsReadAt"]
        .get(SUBSCRIPTION.to_lowercase())
        .is_some());

    // Thirteen hours on: amortized cost only for the first; the second, whole. The tenant's
    // hold on the second has long passed.
    w.fake.azure_limited.lock().clear();
    forget_pacers();
    let later = now + Duration::hours(13);
    let second = w.read(azure, later).await?;
    assert_eq!(second.summary["warnings"], json!([]), "{}", second.summary);
    let asked = w.fake.cost_queries(SUBSCRIPTION);
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert_eq!(asked[2]["type"], "AmortizedCost");
    let asked_b = w.fake.cost_queries(SUBSCRIPTION_B);
    let answered_b: Vec<&Value> = asked_b.iter().skip(1).collect();
    assert_eq!(
        answered_b
            .iter()
            .map(|query| query["type"].clone())
            .collect::<Vec<_>>(),
        vec![json!("AmortizedCost"), json!("ActualCost")]
    );
    let (_, read_b) = w.account("azure", SUBSCRIPTION_B).await?;
    assert_eq!(read_b["state"], "reading", "{read_b}");
    assert!(close(&read_b["monthToDate"], 8.0), "{read_b}");
    assert!(
        second.state.get("costsPending").is_none(),
        "{}",
        second.state
    );
    // The first's billed cost stays as its actual cost said.
    let kept = w.kept(account).await?;
    let latest = kept
        .iter()
        .find(|row| row["day"] == json!(day_of(today)))
        .ok_or("today's cost is kept")?;
    assert!(close(&latest["billed"], 30.0), "{latest}");
    Ok(())
}
