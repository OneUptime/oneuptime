//! Live PostgreSQL + ClickHouse tests of what a cloud connection's read (`CloudConnection:Read`)
//! reads of its accounts' costs (#14468), against a fake cloud, as Node's
//! `CloudConnectionLanes.runCosts` read them:
//! - an AWS account's costs come from Cost Explorer on each basis: kept in `CloudCostV1`,
//!   summed up on the account (`costSummary`), and the project's budgets are checked against
//!   them. A read within twelve hours leaves them alone; a refused credential fails the read
//!   and keeps what was read before;
//! - a Google Cloud project's costs come from its billing export to BigQuery, with its labels;
//! - an Azure subscription's summary says its costs are not read by this server yet, and keeps
//!   the figures it had.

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
use ou_domain_core::cloud_costs::lane::AZURE_COSTS_NOT_READ;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CostReading};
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

const SECRET: &str = "cloud-costs-test-secret";
const AWS_ACCOUNT: &str = "123456789012";
const GCP_PROJECT: &str = "office-dev-1";
const SUBSCRIPTION: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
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

#[derive(Default)]
struct FakeCloud {
    seen: Mutex<Vec<Seen>>,
    aws_costs: Mutex<Vec<AwsCost>>,
    /// Cost Explorer refuses the credential.
    refuse_costs: Mutex<bool>,
    /// The billing export's rows, each as its cells.
    gcp_rows: Mutex<Vec<Vec<String>>>,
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
            json!({"value": [{"subscriptionId": SUBSCRIPTION, "displayName": "Production", "state": "Enabled"}]}),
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
    costs: CostReading,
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
    let costs = CostReading {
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
/// with their labels as tags. An Azure subscription's costs are not read by this server: its
/// summary says so, and keeps the figures it had.
#[tokio::test]
async fn google_clouds_billing_export_is_read_and_azure_says_it_is_not() -> TestResult {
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

    // Azure: the subscription's summary says why its figures do not move, and keeps them.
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
    let subscription = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider",
               "accountId", "cloudConnectionId", "costSummary")
           VALUES ($1, 1, $2, 'Production', 'azure', $3, $4, $5)"#,
    )
    .bind(subscription)
    .bind(w.project_id)
    .bind(SUBSCRIPTION)
    .bind(azure)
    .bind(json!({
        "state": "reading", "currency": "USD", "monthToDate": 42.0, "lastMonth": 300.0,
        "monthFullDays": 40.0, "lastMonthToDate": 150.0, "projectedMonth": 90.0,
        "last30Days": 310.0, "topServices": [], "readAt": "2026-11-30T00:00:00.000Z",
    }))
    .execute(&w.pool)
    .await?;
    let azure_read = w.read(azure, now).await?;
    assert_eq!(
        azure_read.summary["accounts"],
        json!([SUBSCRIPTION]),
        "{}",
        azure_read.summary
    );
    let (_, azure_summary) = w.account("azure", SUBSCRIPTION).await?;
    assert_eq!(azure_summary["state"], "failed", "{azure_summary}");
    assert_eq!(azure_summary["message"], AZURE_COSTS_NOT_READ);
    assert!(
        close(&azure_summary["monthToDate"], 42.0),
        "{azure_summary}"
    );
    assert!(close(&azure_summary["lastMonth"], 300.0), "{azure_summary}");
    Ok(())
}
