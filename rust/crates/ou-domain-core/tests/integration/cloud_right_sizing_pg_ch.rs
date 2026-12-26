//! Live PostgreSQL + ClickHouse tests of OneUptime's own right-sizing pass
//! (`cloud_costs::right_sizing`, #15768) — both standalone and wired inside
//! `CloudConnection:Read` (`CloudConnectionLanes.runSavings`):
//!
//! - end-to-end via `read_single_cloud_connection`: computes OneUptime right-sizing
//!   recommendations (`source = "OneUptime"`, `recommendationId = "oneuptime-rightsize:<id>"`)
//!   from `MetricItemV3` and `CloudCostV1` right after AWS Cost Optimization Hub writes its rows,
//!   skips resources already covered by a cloud recommender's `rightsize`/`idle`/`upgrade` row
//!   (while NOT letting `commitment` rows block right-sizing), removes stale and orphaned
//!   (`cloudResourceId IS NULL`) rows, and counts both cloud and OneUptime recommendations in
//!   `CloudAccount.savingsSummary`;
//! - linked host memory (`Host` + `system.memory.utilization` in `state = 'used'`): high host
//!   memory blocks shrinking, low host memory unlocks a two-step shrink with
//!   `memorySource = "host"` and `memoryHostName`, and unusable host memory (`state = 'free'`) is
//!   ignored cleanly;
//! - distribution-aware ClickHouse aggregation (`Histogram`, `ExponentialHistogram`, `Summary`,
//!   and stale `NULL` marker rows), in-place row updates, and fail-soft no-ClickHouse behavior;
//! - what cannot be read - the readings, the hosts, the costs - leaves a recommendation as it was;
//! - multi-cloud Azure PostgreSQL (`azure/postgresql`, upper-bound savings, case-insensitive
//!   resource cost lookup) and GCP Compute Engine (`gcp/gce_instance`, ratio CPU + Ops Agent
//!   memory in `state = 'used'`, URL `machineType`).

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{testing::fresh_clickhouse_tables, ClickHouseClient};
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_costs::right_sizing::{
    RightSizingRun, RightSizingWriteResult, CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX,
    CLOUD_RIGHT_SIZING_RESOURCES_PER_PAGE,
};
use ou_domain_core::cloud_costs::savings::SAVINGS_SOURCE_ONEUPTIME;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-right-sizing-test-secret";
const AWS_ACCOUNT: &str = "123456789012";
const AZURE_SUBSCRIPTION: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const GCP_PROJECT: &str = "prod-gcp-project";

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn close(actual: &Value, expected: f64) -> bool {
    actual
        .as_f64()
        .is_some_and(|value| (value - expected).abs() < 0.02)
}

// ---------------------------------------------------------------------------------------
// Fake AWS cloud for end-to-end `read_single_cloud_connection`
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct FakeAws {
    recommendations: Mutex<Vec<Value>>,
}

async fn handle_aws(
    State(fake): State<Arc<FakeAws>>,
    uri: Uri,
    headers: HeaderMap,
    _body: Bytes,
) -> Response {
    let path = uri.path();
    if path.starts_with("/aws/sts/") {
        return (
            StatusCode::OK,
            [("content-type", "text/xml")],
            format!(
                "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::{AWS_ACCOUNT}:user/reader</Arn><UserId>AIDAREADER</UserId><Account>{AWS_ACCOUNT}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"
            ),
        )
            .into_response();
    }
    let target = headers
        .get("x-amz-target")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();

    let payload = match target {
        "GraniteServiceVersion20100801.ListMetrics" => json!({ "Metrics": [{
            "Namespace": "AWS/EC2",
            "MetricName": "CPUUtilization",
            "Dimensions": [{ "Name": "InstanceId", "Value": "i-0000000000000001" }],
        }]}),
        "CostOptimizationHubService.ListRecommendations" => {
            let items = fake.recommendations.lock().clone();
            json!({ "items": items })
        }
        "CostOptimizationHubService.GetRecommendation" => {
            json!({
                "recommendedResourceDetails": {
                    "computeSavingsPlans": {
                        "configuration": {
                            "term": "ThreeYears",
                            "paymentOption": "NoUpfront",
                            "hourlyCommitment": "0.125"
                        },
                        "costCalculation": {
                            "pricing": { "estimatedMonthlyCommitment": 91.25 }
                        }
                    }
                }
            })
        }
        "AWSInsightsIndexService.GetCostAndUsage" => {
            json!({ "ResultsByTime": [] })
        }
        "AWSInsightsIndexService.GetCostAndUsageWithResources" => {
            return (
                StatusCode::BAD_REQUEST,
                [("content-type", "application/x-amz-json-1.1")],
                json!({"__type": "DataUnavailableException", "Message": "Resource-level data is not available."}).to_string(),
            )
                .into_response();
        }
        "AWSInsightsIndexService.GetSavingsPlansCoverage" => {
            json!({ "SavingsPlansCoverages": [] })
        }
        "AWSInsightsIndexService.GetSavingsPlansUtilization" => {
            json!({ "Total": {} })
        }
        "AWSInsightsIndexService.GetReservationCoverage" => {
            json!({ "Total": {} })
        }
        "AWSInsightsIndexService.GetReservationUtilization" => {
            json!({ "Total": {} })
        }
        _ => json!({}),
    };

    (
        StatusCode::OK,
        [("content-type", "application/x-amz-json-1.1")],
        payload.to_string(),
    )
        .into_response()
}

async fn start_fake_aws(
    fake: Arc<FakeAws>,
) -> Result<(String, tokio::task::JoinHandle<()>), AnyError> {
    let app = Router::new().fallback(handle_aws).with_state(fake);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), handle))
}

fn hub_item(id: &str, action: &str, savings: f64, arn: &str) -> Value {
    json!({
        "recommendationId": id,
        "accountId": AWS_ACCOUNT,
        "region": "us-east-1",
        "resourceId": arn,
        "resourceArn": arn,
        "currentResourceType": "Ec2Instance",
        "actionType": action,
        "currentResourceSummary": "m5.2xlarge",
        "recommendedResourceSummary": "m5.xlarge",
        "estimatedMonthlySavings": savings,
        "estimatedMonthlyCost": 240.0,
        "currencyCode": "USD",
        "implementationEffort": "VeryLow",
    })
}

// ---------------------------------------------------------------------------------------
// Postgres & ClickHouse seed helpers
// ---------------------------------------------------------------------------------------

async fn create_project(pool: &PgPool) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let slug = format!("proj-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked",
               "requireSsoForLogin", "isFeatureFlagMonitorGroupsEnabled", "workflowRunsInLast30Days")
           VALUES ($1, 1, $2, $2, FALSE, FALSE, FALSE, 0)"#,
    )
    .bind(id)
    .bind(&slug)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn create_connection(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    config: Value,
    secrets: Value,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let slug = format!("conn-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
               ("_id", "version", "projectId", "name", "provider", "isEnabled",
                "config", "secrets")
           VALUES ($1, 1, $2, $3, $4, TRUE, $5, $6)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&slug)
    .bind(provider)
    .bind(config)
    .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn create_account(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    account_id: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount"
               ("_id", "version", "projectId", "name", "provider", "accountId")
           VALUES ($1, 1, $2, $3, $4, $3)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(account_id)
    .bind(provider)
    .execute(pool)
    .await?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn create_resource(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    provider: &str,
    resource_type: &str,
    name: &str,
    account_id: &str,
    region: &str,
    provider_resource_id: &str,
    properties: Value,
    telemetry_attributes: Value,
    is_archived: bool,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let slug = format!("res-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "CloudResource"
               ("_id", "version", "projectId", "name", "slug", "resourceIdentifier",
                "cloudProvider", "cloudResourceType", "providerResourceId",
                "cloudConnectionId", "cloudAccountId", "cloudRegion",
                "cloudProperties", "telemetryAttributes",
                "cloudResourceKind", "isArchived")
           VALUES ($1, 1, $2, $3, $4, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'resource', $13)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(&slug)
    .bind(provider)
    .bind(resource_type)
    .bind(provider_resource_id)
    .bind(connection_id)
    .bind(account_id)
    .bind(region)
    .bind(properties)
    .bind(telemetry_attributes)
    .bind(is_archived)
    .execute(pool)
    .await?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn create_host(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    host_identifier: &str,
    cloud_provider: &str,
    cloud_account_id: &str,
    cloud_region: &str,
    host_id: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let slug = format!("host-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Host"
               ("_id", "version", "projectId", "name", "slug", "hostIdentifier",
                "cloudProvider", "cloudAccountId", "cloudRegion", "hostId")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(&slug)
    .bind(host_identifier)
    .bind(cloud_provider)
    .bind(cloud_account_id)
    .bind(cloud_region)
    .bind(host_id)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_stale_oneuptime_rec(
    pool: &PgPool,
    project_id: Uuid,
    cloud_account_id: Uuid,
    provider: &str,
    cloud_resource_id: Option<Uuid>,
    recommendation_id: &str,
    last_seen_at: DateTime<Utc>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudCostRecommendation"
               ("_id", "version", "projectId", "cloudAccountId", "cloudResourceId", "provider",
                "recommendationId", "kind", "action", "monthlySavings", "currency", "source",
                "lastSeenAt", "currentConfiguration", "recommendedConfiguration")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'rightsize', 'Resize old', 99.0, 'USD', $7, $8,
                   'm5.2xlarge', 'm5.xlarge')"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(cloud_account_id)
    .bind(cloud_resource_id)
    .bind(provider)
    .bind(recommendation_id)
    .bind(SAVINGS_SOURCE_ONEUPTIME)
    .bind(last_seen_at)
    .execute(pool)
    .await?;
    Ok(id)
}

fn gauge_row(
    project_id: Uuid,
    name: &str,
    at: DateTime<Utc>,
    retention_date: DateTime<Utc>,
    attributes: Value,
    value: f64,
) -> String {
    let keys: Vec<String> = attributes
        .as_object()
        .map(|obj| obj.keys().cloned().collect())
        .unwrap_or_default();
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": "",
        "primaryEntityType": "CloudResource",
        "name": name,
        "metricPointType": "Gauge",
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "attributes": attributes,
        "attributeKeys": keys,
        "value": value,
        "retentionDate": retention_date.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
    .to_string()
}

/// Generates `count` evenly spaced Gauge points from `now - span_hours` to `now - 10m`.
fn metric_series(
    project_id: Uuid,
    name: &str,
    attributes: Value,
    now: DateTime<Utc>,
    span_hours: i64,
    count: usize,
    value_at: impl Fn(usize) -> f64,
) -> Vec<String> {
    let retention = now + Duration::days(30);
    let end = now - Duration::minutes(10);
    let start = now - Duration::hours(span_hours);
    let total_secs = (end - start).num_seconds().max(1);
    let denom = (count.saturating_sub(1)).max(1) as i64;
    (0..count)
        .map(|i| {
            let offset = (total_secs * (i as i64)) / denom;
            let at = start + Duration::seconds(offset);
            gauge_row(
                project_id,
                name,
                at,
                retention,
                attributes.clone(),
                value_at(i),
            )
        })
        .collect()
}

async fn insert_metrics(clickhouse: &ClickHouseClient, rows: &[String]) -> TestResult {
    if rows.is_empty() {
        return Ok(());
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", rows.join("\n").as_bytes())
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_daily_costs(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    cloud_account_id: Uuid,
    connection_id: Uuid,
    provider: &str,
    account_id: &str,
    resource_id: &str,
    currency: &str,
    now: DateTime<Utc>,
    days: i64,
    daily_cost: f64,
) -> TestResult {
    let mut rows = Vec::with_capacity(usize::try_from(days).unwrap_or(0));
    let today = now.date_naive();
    let read_at = now.format("%Y-%m-%d %H:%M:%S").to_string();
    for offset in 1..=days {
        let day = today - Duration::days(offset);
        let day_str = format!("{} 00:00:00", day.format("%Y-%m-%d"));
        rows.push(
            json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": read_at,
                "projectId": project_id.to_string(),
                "cloudAccountId": cloud_account_id.to_string(),
                "cloudConnectionId": connection_id.to_string(),
                "provider": provider,
                "accountId": account_id,
                "day": day_str,
                "service": "Compute",
                "region": "us-east-1",
                "resourceId": resource_id,
                "cost": daily_cost,
                "amortizedCost": daily_cost,
                "netCost": daily_cost,
                "currency": currency,
                "costInUsd": daily_cost,
                "amortizedCostInUsd": daily_cost,
                "netCostInUsd": daily_cost,
                "readAt": read_at,
                "tags": {},
            })
            .to_string(),
        );
    }
    clickhouse
        .insert_json_each_row_bytes("CloudCostV1", rows.join("\n").as_bytes())
        .await?;
    Ok(())
}

/// OneUptime's own right-sizing of a connection, with time for all its resources.
async fn run_right_sizing(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    connection_id: Uuid,
    provider: &str,
    account_rows: &HashMap<String, Uuid>,
    now: DateTime<Utc>,
) -> RightSizingWriteResult {
    RightSizingRun {
        pool,
        clickhouse,
        project_id,
        connection_id,
        provider,
        account_rows,
        now,
        resources_per_page: CLOUD_RIGHT_SIZING_RESOURCES_PER_PAGE,
        after: None,
        until: Instant::now() + std::time::Duration::from_secs(120),
    }
    .run()
    .await
}

async fn load_recommendations(pool: &PgPool, project_id: Uuid) -> Result<Vec<Value>, AnyError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "version", "recommendationId", "cloudAccountId", "cloudResourceId",
                  "provider", "kind", "action", "resourceId", "resourceType", "resourceName",
                  "region", "currentConfiguration", "recommendedConfiguration",
                  "monthlySavings"::float8 AS "monthlySavings",
                  "monthlyCost"::float8 AS "monthlyCost",
                  "currency", "effort", "source", "evidence", "lastSeenAt"
           FROM "CloudCostRecommendation"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "recommendationId""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(json!({
            "id": row.try_get::<Uuid, _>("_id")?.to_string(),
            "version": row.try_get::<i32, _>("version")?,
            "recommendationId": row.try_get::<String, _>("recommendationId")?,
            "cloudAccountId": row.try_get::<Option<Uuid>, _>("cloudAccountId")?.map(|id| id.to_string()),
            "cloudResourceId": row.try_get::<Option<Uuid>, _>("cloudResourceId")?.map(|id| id.to_string()),
            "provider": row.try_get::<String, _>("provider")?,
            "kind": row.try_get::<String, _>("kind")?,
            "action": row.try_get::<String, _>("action")?,
            "resourceId": row.try_get::<Option<String>, _>("resourceId")?,
            "resourceType": row.try_get::<Option<String>, _>("resourceType")?,
            "resourceName": row.try_get::<Option<String>, _>("resourceName")?,
            "region": row.try_get::<Option<String>, _>("region")?,
            "currentConfiguration": row.try_get::<Option<String>, _>("currentConfiguration")?,
            "recommendedConfiguration": row.try_get::<Option<String>, _>("recommendedConfiguration")?,
            "monthlySavings": row.try_get::<f64, _>("monthlySavings")?,
            "monthlyCost": row.try_get::<Option<f64>, _>("monthlyCost")?,
            "currency": row.try_get::<String, _>("currency")?,
            "effort": row.try_get::<Option<String>, _>("effort")?,
            "source": row.try_get::<String, _>("source")?,
            "evidence": row.try_get::<Option<Value>, _>("evidence")?,
            "lastSeenAt": row.try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")?.map(iso),
        }));
    }
    Ok(out)
}

fn find_rec<'a>(rows: &'a [Value], rec_id: &str) -> Option<&'a Value> {
    rows.iter().find(|row| row["recommendationId"] == rec_id)
}

fn build_reading(
    pool: PgPool,
    clickhouse: ClickHouseClient,
    base_url: String,
) -> Result<CloudReading, AnyError> {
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
    let deps = ExecutorDeps::new(pool, Arc::new(service), cache.clone())
        .with_pubsub(cache)
        .with_clickhouse(clickhouse);
    let clouds = Clouds::local(
        &base_url,
        AwsKeys {
            access_key_id: "AKIASERVER".to_string(),
            secret_access_key: "server-secret".to_string(),
            session_token: None,
        },
    );
    Ok(CloudReading {
        deps,
        clouds: clouds.map_err(|err| err.to_string()),
        base_url: "https://oneuptime.example.com".to_string(),
    })
}

// ---------------------------------------------------------------------------------------
// Test 1: Full `read_single_cloud_connection` end-to-end with AWS Cost Optimization Hub
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn aws_connection_read_keeps_oneuptime_right_sizing_beside_cloud_recommendations(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        or_skip!(fresh_clickhouse_tables(&["MetricItemV3", "CloudCostV1"]).await?);
    let fake = Arc::new(FakeAws::default());
    let (base_url, server) = start_fake_aws(Arc::clone(&fake)).await?;

    let now = Utc::now();
    let yesterday = now - Duration::days(1);
    let project_id = create_project(&pool).await?;
    let account_id = create_account(&pool, project_id, "aws", AWS_ACCOUNT).await?;
    let conn_id = create_connection(
        &pool,
        project_id,
        "aws",
        json!({"authMethod": "aws-access-key", "accessKeyId": "AKIATEST000000000001"}),
        json!({"secretAccessKey": "test-secret"}),
    )
    .await?;

    let arn_over = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000001";
    let arn_covered = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000002";
    let arn_busy = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000003";
    let arn_archived = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000004";

    let res_over = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "web-over",
        AWS_ACCOUNT,
        "us-east-1",
        arn_over,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000001", "cloud.region": "us-east-1"}),
        false,
    )
    .await?;
    let res_covered = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "web-covered",
        AWS_ACCOUNT,
        "us-east-1",
        arn_covered,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000002", "cloud.region": "us-east-1"}),
        false,
    )
    .await?;
    let res_busy = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "web-busy",
        AWS_ACCOUNT,
        "us-east-1",
        arn_busy,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000003", "cloud.region": "us-east-1"}),
        false,
    )
    .await?;
    let res_archived = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "web-archived",
        AWS_ACCOUNT,
        "us-east-1",
        arn_archived,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000004", "cloud.region": "us-east-1"}),
        true,
    )
    .await?;

    // Stale OneUptime rows that must be cleaned up:
    // - covered by AWS Rightsize recommendation now
    // - busy resource that is no longer over-provisioned
    // - archived resource
    // - orphaned row whose CloudResource was deleted (cloudResourceId IS NULL)
    let stale_covered_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_covered}");
    let stale_busy_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_busy}");
    let stale_archived_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_archived}");
    let orphan_id = format!(
        "{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{}",
        Uuid::new_v4()
    );
    insert_stale_oneuptime_rec(
        &pool,
        project_id,
        account_id,
        "aws",
        Some(res_covered),
        &stale_covered_id,
        yesterday,
    )
    .await?;
    insert_stale_oneuptime_rec(
        &pool,
        project_id,
        account_id,
        "aws",
        Some(res_busy),
        &stale_busy_id,
        yesterday,
    )
    .await?;
    insert_stale_oneuptime_rec(
        &pool,
        project_id,
        account_id,
        "aws",
        Some(res_archived),
        &stale_archived_id,
        yesterday,
    )
    .await?;
    insert_stale_oneuptime_rec(
        &pool, project_id, account_id, "aws", None, &orphan_id, yesterday,
    )
    .await?;

    // AWS Cost Optimization Hub returns:
    // - Rightsize for i-0000000000000002 ($60/mo) -> must suppress OneUptime right-sizing for it
    // - PurchaseSavingsPlans (Commitment, $100/mo) referencing i-0000000000000003 -> must NOT suppress right-sizing evaluation
    *fake.recommendations.lock() = vec![
        hub_item("hub-rightsize-covered", "Rightsize", 60.0, arn_covered),
        hub_item("hub-commit-busy", "PurchaseSavingsPlans", 100.0, arn_busy),
    ];

    // Seed 14 days (300 samples) of AWS EC2 CPU metrics in MetricItemV3.
    let mut metrics = Vec::new();
    metrics.extend(metric_series(
        project_id,
        "amazonaws.com/aws/ec2/cpuutilization",
        json!({"InstanceId": "i-0000000000000001", "cloud.region": "us-east-1"}),
        now,
        14 * 24,
        300,
        |i| {
            if i == 150 {
                32.0
            } else if i.is_multiple_of(20) {
                18.0
            } else {
                10.0
            }
        },
    ));
    metrics.extend(metric_series(
        project_id,
        "amazonaws.com/aws/ec2/cpuutilization",
        json!({"InstanceId": "i-0000000000000002", "cloud.region": "us-east-1"}),
        now,
        14 * 24,
        300,
        |_| 5.0,
    ));
    metrics.extend(metric_series(
        project_id,
        "amazonaws.com/aws/ec2/cpuutilization",
        json!({"InstanceId": "i-0000000000000003", "cloud.region": "us-east-1"}),
        now,
        14 * 24,
        300,
        |_| 72.0,
    ));
    insert_metrics(&clickhouse, &metrics).await?;

    // Seed 30 days of $10/day cost in CloudCostV1 for i-over.
    insert_daily_costs(
        &clickhouse,
        project_id,
        account_id,
        conn_id,
        "aws",
        AWS_ACCOUNT,
        arn_over,
        "USD",
        now,
        30,
        10.0,
    )
    .await?;

    // Mark costs as already read recently so `run_costs` does not overwrite our 30 days of
    // seeded `CloudCostV1` rows, while `run_savings` (no `savingsReadAt`) IS due.
    sqlx::query(r#"UPDATE "CloudConnection" SET "pullState" = $2 WHERE "_id" = $1"#)
        .bind(conn_id)
        .bind(json!({"costsReadAt": iso(now), "costsVersion": 4}))
        .execute(&pool)
        .await?;

    // Run full connection read.
    let reading = build_reading(pool.clone(), clickhouse.clone(), base_url)?;
    let ran = read_single_cloud_connection(&pool, conn_id, SECRET, Some(&reading), now).await?;
    assert!(ran, "connection read should run");

    let recs = load_recommendations(&pool, project_id).await?;
    let over_rec_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_over}");

    // Exactly 3 recommendations remain: 2 from AWS Cost Optimization Hub + 1 from OneUptime for web-over.
    assert_eq!(recs.len(), 3, "recs: {recs:#?}");
    assert!(find_rec(&recs, "hub-rightsize-covered").is_some());
    assert!(find_rec(&recs, "hub-commit-busy").is_some());
    assert!(
        find_rec(&recs, &stale_covered_id).is_none(),
        "covered resource's stale OneUptime row must be removed"
    );
    assert!(
        find_rec(&recs, &stale_busy_id).is_none(),
        "busy resource's stale OneUptime row must be removed"
    );
    assert!(
        find_rec(&recs, &stale_archived_id).is_none(),
        "archived resource's stale OneUptime row must be removed"
    );
    assert!(
        find_rec(&recs, &orphan_id).is_none(),
        "orphaned OneUptime row (NULL cloudResourceId) must be removed"
    );

    let over =
        find_rec(&recs, &over_rec_id).ok_or("missing OneUptime right-sizing row for web-over")?;
    assert_eq!(over["source"], SAVINGS_SOURCE_ONEUPTIME);
    assert_eq!(over["kind"], "rightsize");
    assert_eq!(over["action"], "Rightsize");
    assert_eq!(over["resourceId"], arn_over);
    assert_eq!(over["resourceType"], "EC2 instance");
    assert_eq!(over["resourceName"], "web-over");
    assert_eq!(over["region"], "us-east-1");
    assert_eq!(over["currentConfiguration"], "m5.2xlarge");
    assert_eq!(over["recommendedConfiguration"], "m5.xlarge");
    assert_eq!(over["cloudResourceId"], res_over.to_string());
    assert_eq!(over["cloudAccountId"], account_id.to_string());
    assert_eq!(over["currency"], "USD");
    assert_eq!(over["effort"], "Medium");
    assert!(
        close(&over["monthlyCost"], 304.38),
        "monthlyCost: {}",
        over["monthlyCost"]
    );
    assert!(
        close(&over["monthlySavings"], 152.19),
        "monthlySavings: {}",
        over["monthlySavings"]
    );
    let evidence = &over["evidence"];
    assert_eq!(evidence["observedDays"], json!(14), "evidence: {evidence}");
    assert_eq!(evidence["factor"], json!(2), "evidence: {evidence}");
    assert_eq!(
        evidence["memoryPeakPercent"],
        Value::Null,
        "evidence: {evidence}"
    );
    assert_eq!(
        evidence["isSavingUpperBound"],
        json!(false),
        "evidence: {evidence}"
    );
    assert!(
        evidence.get("memorySource").is_none(),
        "evidence: {evidence}"
    );
    assert!(
        close(&evidence["cpuP95Percent"], 18.0),
        "evidence: {evidence}"
    );
    assert!(
        close(&evidence["cpuMaxPercent"], 32.0),
        "evidence: {evidence}"
    );

    // Account savingsSummary must include BOTH AWS Cost Optimization Hub AND OneUptime right-sizing!
    let summary: Value =
        sqlx::query_scalar(r#"SELECT "savingsSummary" FROM "CloudAccount" WHERE "_id" = $1"#)
            .bind(account_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(summary["state"], "reading", "{summary}");
    assert_eq!(summary["count"], json!(3), "{summary}");
    assert!(
        close(&summary["monthlySavings"], 60.0 + 100.0 + 152.19),
        "savingsSummary should sum cloud + OneUptime right-sizing: {summary}"
    );
    assert_eq!(
        summary["byKind"]["rightsize"]["count"],
        json!(2),
        "{summary}"
    );
    assert!(
        close(
            &summary["byKind"]["rightsize"]["monthlySavings"],
            60.0 + 152.19
        ),
        "{summary}"
    );
    assert_eq!(
        summary["byKind"]["commitment"]["count"],
        json!(1),
        "{summary}"
    );

    server.abort();
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 2: Linked host memory (`Host` + `system.memory.utilization` in `state = 'used'`)
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn linked_host_memory_gates_and_deepens_vm_right_sizing() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        or_skip!(fresh_clickhouse_tables(&["MetricItemV3", "CloudCostV1"]).await?);

    let now = Utc::now();
    let project_id = create_project(&pool).await?;
    let account_id = create_account(&pool, project_id, "aws", AWS_ACCOUNT).await?;
    let conn_id = create_connection(&pool, project_id, "aws", json!({}), json!({})).await?;
    let account_rows: HashMap<String, Uuid> =
        HashMap::from([(AWS_ACCOUNT.to_string(), account_id)]);

    let arn_hot = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000011";
    let arn_mid = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000014";
    let arn_low = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000012";
    let arn_free = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000013";

    let res_hot = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "vm-hot-mem",
        AWS_ACCOUNT,
        "us-east-1",
        arn_hot,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000011", "cloud.region": "us-east-1"}),
        false,
    )
    .await?;
    let res_mid = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "vm-mid-mem",
        AWS_ACCOUNT,
        "us-east-1",
        arn_mid,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000014", "cloud.region": "us-east-1"}),
        false,
    )
    .await?;
    let res_low = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "vm-low-mem",
        AWS_ACCOUNT,
        "us-east-1",
        arn_low,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000012", "cloud.region": "us-east-1"}),
        false,
    )
    .await?;
    let res_free = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "vm-free-only",
        AWS_ACCOUNT,
        "us-east-1",
        arn_free,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000013", "cloud.region": "us-east-1"}),
        false,
    )
    .await?;

    create_host(
        &pool,
        project_id,
        "prod-web-hot-mem",
        "host-ident-hot",
        "aws",
        AWS_ACCOUNT,
        "us-east-1",
        "i-0000000000000011",
    )
    .await?;
    create_host(
        &pool,
        project_id,
        "prod-web-mid-mem",
        "host-ident-mid",
        "aws",
        AWS_ACCOUNT,
        "us-east-1",
        "i-0000000000000014",
    )
    .await?;
    create_host(
        &pool,
        project_id,
        "prod-web-low-mem",
        "host-ident-low",
        "aws",
        AWS_ACCOUNT,
        "us-east-1",
        "i-0000000000000012",
    )
    .await?;
    create_host(
        &pool,
        project_id,
        "prod-web-free-only",
        "host-ident-free",
        "aws",
        AWS_ACCOUNT,
        "us-east-1",
        "i-0000000000000013",
    )
    .await?;

    let mut metrics = Vec::new();
    for instance_id in [
        "i-0000000000000011",
        "i-0000000000000014",
        "i-0000000000000012",
        "i-0000000000000013",
    ] {
        metrics.extend(metric_series(
            project_id,
            "amazonaws.com/aws/ec2/cpuutilization",
            json!({"InstanceId": instance_id, "cloud.region": "us-east-1"}),
            now,
            14 * 24,
            300,
            |i| if i == 150 { 20.0 } else { 10.0 },
        ));
    }
    // Host memory in 0..1 ratio (scaled by 100 in right_sizing.rs):
    // - host-ident-hot: 60% used -> halving would push to 120% > 70% ceiling -> blocks shrink!
    metrics.extend(metric_series(
        project_id,
        "system.memory.utilization",
        json!({"resource.host.name": "host-ident-hot", "state": "used"}),
        now,
        8 * 24,
        300,
        |_| 0.60,
    ));
    // - host-ident-mid: 25% used -> halving pushes to 50% <= 70%, quartering pushes to 100% > 70% -> caps at 1 step!
    metrics.extend(metric_series(
        project_id,
        "system.memory.utilization",
        json!({"resource.host.name": "host-ident-mid", "state": "used"}),
        now,
        8 * 24,
        300,
        |_| 0.25,
    ));
    // - host-ident-low: 12.34% used -> quartering pushes to 49.36% <= 70% -> 2-step shrink!
    metrics.extend(metric_series(
        project_id,
        "system.memory.utilization",
        json!({"resource.host.name": "host-ident-low", "state": "used"}),
        now,
        8 * 24,
        300,
        |_| 0.1234,
    ));
    // - host-ident-free: only `state = 'free'` -> ignored -> falls back to CPU-only 2-step shrink!
    metrics.extend(metric_series(
        project_id,
        "system.memory.utilization",
        json!({"resource.host.name": "host-ident-free", "state": "free"}),
        now,
        8 * 24,
        300,
        |_| 0.85,
    ));
    insert_metrics(&clickhouse, &metrics).await?;

    for arn in [arn_hot, arn_mid, arn_low, arn_free] {
        insert_daily_costs(
            &clickhouse,
            project_id,
            account_id,
            conn_id,
            "aws",
            AWS_ACCOUNT,
            arn,
            "USD",
            now,
            30,
            10.0,
        )
        .await?;
    }

    let result = run_right_sizing(
        &pool,
        Some(&clickhouse),
        project_id,
        conn_id,
        "aws",
        &account_rows,
        now,
    )
    .await;
    assert_eq!(result.judged, 4, "{result:?}");
    assert_eq!(result.sized_on_host_memory, 3, "{result:?}");
    assert_eq!(result.kept, 3, "{result:?}");

    let recs = load_recommendations(&pool, project_id).await?;
    assert_eq!(recs.len(), 3, "{recs:#?}");
    let hot_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_hot}");
    let mid_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_mid}");
    let low_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_low}");
    let free_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_free}");

    assert!(
        find_rec(&recs, &hot_id).is_none(),
        "60% host memory must block shrink"
    );

    let mid = find_rec(&recs, &mid_id).ok_or("mid-memory VM should shrink 1 step")?;
    assert_eq!(mid["recommendedConfiguration"], "m5.xlarge");
    assert!(
        close(&mid["monthlySavings"], 152.19),
        "50% saving on $304.38: {}",
        mid["monthlySavings"]
    );
    assert_eq!(mid["evidence"]["factor"], json!(2));
    assert_eq!(mid["evidence"]["memoryPeakPercent"], json!(25));
    assert_eq!(mid["evidence"]["memorySource"], json!("host"));
    assert_eq!(mid["evidence"]["memoryHostName"], json!("prod-web-mid-mem"));

    let low = find_rec(&recs, &low_id).ok_or("low-memory VM should shrink to quarter")?;
    assert_eq!(low["currentConfiguration"], "m5.2xlarge");
    assert_eq!(low["recommendedConfiguration"], "m5.large");
    assert!(
        close(&low["monthlySavings"], 228.28),
        "75% saving on $304.38: {}",
        low["monthlySavings"]
    );
    assert_eq!(low["evidence"]["factor"], json!(4));
    assert_eq!(low["evidence"]["memoryPeakPercent"], json!(12.3));
    assert_eq!(low["evidence"]["memorySource"], json!("host"));
    assert_eq!(low["evidence"]["memoryHostName"], json!("prod-web-low-mem"));

    let free = find_rec(&recs, &free_id).ok_or("free-only host memory must be ignored")?;
    assert_eq!(free["recommendedConfiguration"], "m5.large");
    assert_eq!(free["evidence"]["memoryPeakPercent"], Value::Null);
    assert!(free["evidence"].get("memorySource").is_none());

    // Now memory spikes on host-ident-low (65% used) -> re-running must delete its row!
    let spike = vec![gauge_row(
        project_id,
        "system.memory.utilization",
        now - Duration::minutes(5),
        now + Duration::days(30),
        json!({"resource.host.name": "host-ident-low", "state": "used"}),
        0.65,
    )];
    insert_metrics(&clickhouse, &spike).await?;

    let second = run_right_sizing(
        &pool,
        Some(&clickhouse),
        project_id,
        conn_id,
        "aws",
        &account_rows,
        now + Duration::minutes(1),
    )
    .await;
    assert_eq!(second.kept, 2, "{second:?}");
    assert_eq!(second.removed, 1, "{second:?}");
    let after = load_recommendations(&pool, project_id).await?;
    assert!(
        find_rec(&after, &low_id).is_none(),
        "row must be deleted once host memory climbs"
    );
    assert!(find_rec(&after, &mid_id).is_some());
    assert!(find_rec(&after, &free_id).is_some());

    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 3: Distribution point types, stale markers, in-place updates, no ClickHouse
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn clickhouse_distribution_point_types_stale_markers_and_update_in_place() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        or_skip!(fresh_clickhouse_tables(&["MetricItemV3", "CloudCostV1"]).await?);

    let now = Utc::now();
    let retention = now + Duration::days(30);
    let project_id = create_project(&pool).await?;
    let account_id = create_account(&pool, project_id, "aws", AWS_ACCOUNT).await?;
    let conn_id = create_connection(&pool, project_id, "aws", json!({}), json!({})).await?;
    let account_rows: HashMap<String, Uuid> =
        HashMap::from([(AWS_ACCOUNT.to_string(), account_id)]);

    let arn_hist = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000021";
    let res_hist = create_resource(
        &pool,
        project_id,
        conn_id,
        "aws",
        "AWS::EC2::Instance",
        "web-hist",
        AWS_ACCOUNT,
        "us-east-1",
        arn_hist,
        json!({"InstanceType": "m5.2xlarge"}),
        json!({"InstanceId": "i-0000000000000021", "cloud.region": "us-east-1"}),
        false,
    )
    .await?;

    // Mix Histogram, ExponentialHistogram, Summary, and stale marker rows (`value: null, count: null`).
    let attrs = json!({"InstanceId": "i-0000000000000021", "cloud.region": "us-east-1"});
    let keys = vec!["InstanceId", "cloud.region"];
    let start = now - Duration::days(10);
    let end = now - Duration::minutes(10);
    let span_secs = (end - start).num_seconds();
    let mut rows = Vec::new();
    for i in 0..300_usize {
        let at = start + Duration::seconds((span_secs * (i as i64)) / 299);
        let at_str = at.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let created = at.format("%Y-%m-%d %H:%M:%S").to_string();
        let ret = retention.format("%Y-%m-%d %H:%M:%S").to_string();
        let nanos = u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0);
        let row = match i % 3 {
            0 => json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": created,
                "projectId": project_id.to_string(),
                "primaryEntityId": "",
                "primaryEntityType": "CloudResource",
                "name": "amazonaws.com/aws/ec2/cpuutilization",
                "metricPointType": "Histogram",
                "time": at_str,
                "timeUnixNano": nanos,
                "attributes": attrs,
                "attributeKeys": keys,
                "count": 2,
                "sum": 20.0,
                "min": 8.0,
                "max": 12.0,
                "bucketCounts": [0, 2, 0],
                "explicitBounds": [5.0, 15.0],
                "retentionDate": ret,
            }),
            1 => json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": created,
                "projectId": project_id.to_string(),
                "primaryEntityId": "",
                "primaryEntityType": "CloudResource",
                "name": "amazonaws.com/aws/ec2/cpuutilization",
                "metricPointType": "ExponentialHistogram",
                "time": at_str,
                "timeUnixNano": nanos,
                "attributes": attrs,
                "attributeKeys": keys,
                "count": 1,
                "sum": 11.0,
                "min": 11.0,
                "max": 11.0,
                "scale": 0,
                "positiveOffset": 3,
                "positiveBucketCounts": [1],
                "retentionDate": ret,
            }),
            _ => json!({
                "_id": Uuid::now_v7().to_string(),
                "createdAt": created,
                "projectId": project_id.to_string(),
                "primaryEntityId": "",
                "primaryEntityType": "CloudResource",
                "name": "amazonaws.com/aws/ec2/cpuutilization",
                "metricPointType": "Summary",
                "time": at_str,
                "timeUnixNano": nanos,
                "attributes": attrs,
                "attributeKeys": keys,
                "count": 1,
                "sum": 14.0,
                "summaryQuantiles": [0.5, 0.95, 0.99],
                "summaryValues": [9.0, 14.0, 18.0],
                "retentionDate": ret,
            }),
        };
        rows.push(row.to_string());
    }
    // Add a stale marker (`value: null, count: null`) 13 days old
    // that must be ignored by METRIC_ROW_HAS_RECORDED_VALUE_SQL.
    let stale_at = now - Duration::days(13);
    rows.push(
        json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": stale_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": "",
            "primaryEntityType": "CloudResource",
            "name": "amazonaws.com/aws/ec2/cpuutilization",
            "metricPointType": "Gauge",
            "time": stale_at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": u64::try_from(stale_at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
            "attributes": attrs,
            "attributeKeys": keys,
            "value": Value::Null,
            "count": Value::Null,
            "retentionDate": retention.format("%Y-%m-%d %H:%M:%S").to_string(),
        })
        .to_string(),
    );
    insert_metrics(&clickhouse, &rows).await?;

    insert_daily_costs(
        &clickhouse,
        project_id,
        account_id,
        conn_id,
        "aws",
        AWS_ACCOUNT,
        arn_hist,
        "USD",
        now,
        10,
        8.0,
    )
    .await?;

    let first = run_right_sizing(
        &pool,
        Some(&clickhouse),
        project_id,
        conn_id,
        "aws",
        &account_rows,
        now,
    )
    .await;
    assert_eq!(first.judged, 1, "{first:?}");
    assert_eq!(first.kept, 1, "{first:?}");

    let rec_id = format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{res_hist}");
    let recs_before = load_recommendations(&pool, project_id).await?;
    let before = find_rec(&recs_before, &rec_id).ok_or("distribution resource should be sized")?;
    // p95 ~ 14% and max ~ 14% with no memory constraint fit a 2-step shrink (quarter size).
    assert_eq!(before["recommendedConfiguration"], "m5.large");
    assert_eq!(before["version"], json!(1));
    // Stale NULL row 13 days ago must be excluded so observedDays reflects the 10-day real series (~9-10 days), NOT 13!
    assert!(
        before["evidence"]["observedDays"].as_u64().unwrap_or(0) <= 10,
        "stale NULL row 13 days ago must be excluded from min(time): {}",
        before["evidence"]
    );
    let original_row_id = before["id"].clone();

    // Update resource's InstanceType to m5.4xlarge and re-run -> must UPDATE existing row in place!
    sqlx::query(r#"UPDATE "CloudResource" SET "cloudProperties" = $2 WHERE "_id" = $1"#)
        .bind(res_hist)
        .bind(json!({"InstanceType": "m5.4xlarge"}))
        .execute(&pool)
        .await?;

    let second = run_right_sizing(
        &pool,
        Some(&clickhouse),
        project_id,
        conn_id,
        "aws",
        &account_rows,
        now + Duration::hours(1),
    )
    .await;
    assert_eq!(second.kept, 1, "{second:?}");
    assert_eq!(second.removed, 0, "{second:?}");
    let recs_after = load_recommendations(&pool, project_id).await?;
    assert_eq!(recs_after.len(), 1);
    let after = find_rec(&recs_after, &rec_id).ok_or("updated row missing")?;
    assert_eq!(
        after["id"], original_row_id,
        "must update existing row in place"
    );
    assert_eq!(after["version"], json!(2));
    assert_eq!(after["currentConfiguration"], "m5.4xlarge");
    assert_eq!(after["recommendedConfiguration"], "m5.xlarge");

    // Without ClickHouse configured, `run_right_sizing` is a clean no-op that leaves existing rows intact.
    let no_ch = run_right_sizing(
        &pool,
        None,
        project_id,
        conn_id,
        "aws",
        &account_rows,
        now + Duration::hours(2),
    )
    .await;
    assert_eq!(no_ch, RightSizingWriteResult::default());
    assert_eq!(load_recommendations(&pool, project_id).await?.len(), 1);

    Ok(())
}

#[tokio::test]
async fn resources_are_sized_page_by_page_and_the_next_run_goes_on_where_one_stopped() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        or_skip!(fresh_clickhouse_tables(&["MetricItemV3", "CloudCostV1"]).await?);

    let now = Utc::now();
    let project_id = create_project(&pool).await?;
    let account_id = create_account(&pool, project_id, "aws", AWS_ACCOUNT).await?;
    let connection_id = create_connection(&pool, project_id, "aws", json!({}), json!({})).await?;
    let account_rows = HashMap::from([(AWS_ACCOUNT.to_string(), account_id)]);
    // Five machines far too large for what they do.
    let mut metrics = Vec::new();
    for index in 1..=5 {
        let instance = format!("i-{index:016}");
        let arn = format!("arn:aws:ec2:us-east-1:{AWS_ACCOUNT}:instance/{instance}");
        let attributes = json!({"InstanceId": instance, "cloud.region": "us-east-1"});
        create_resource(
            &pool,
            project_id,
            connection_id,
            "aws",
            "AWS::EC2::Instance",
            &instance,
            AWS_ACCOUNT,
            "us-east-1",
            &arn,
            json!({"InstanceType": "m5.2xlarge"}),
            attributes.clone(),
            false,
        )
        .await?;
        metrics.extend(metric_series(
            project_id,
            "amazonaws.com/aws/ec2/cpuutilization",
            attributes,
            now,
            240,
            300,
            |_| 10.0,
        ));
        insert_daily_costs(
            &clickhouse,
            project_id,
            account_id,
            connection_id,
            "aws",
            AWS_ACCOUNT,
            &arn,
            "USD",
            now,
            10,
            8.0,
        )
        .await?;
    }
    insert_metrics(&clickhouse, &metrics).await?;

    let run = RightSizingRun {
        pool: &pool,
        clickhouse: Some(&clickhouse),
        project_id,
        connection_id,
        provider: "aws",
        account_rows: &account_rows,
        now,
        resources_per_page: 2,
        after: None,
        until: Instant::now() + std::time::Duration::from_secs(120),
    };
    // A run whose time is over sizes one page, and the next goes on behind it. What the ones
    // before it kept stays.
    let mut after = None;
    for (kept, together) in [(2, 2), (2, 4), (1, 5)] {
        let short = RightSizingRun {
            after,
            until: Instant::now(),
            ..run
        }
        .run()
        .await;
        assert_eq!((short.kept, short.removed), (kept, 0), "{short:?}");
        assert_eq!(
            load_recommendations(&pool, project_id).await?.len(),
            together
        );
        after = short.stopped_after;
        assert_eq!(after.is_some(), together < 5, "{short:?}");
    }

    // With time, one run comes to all of them.
    let whole = run.run().await;
    assert_eq!((whole.judged, whole.kept), (5, 5), "{whole:?}");
    assert_eq!((whole.removed, whole.stopped_after), (0, None), "{whole:?}");
    assert_eq!(load_recommendations(&pool, project_id).await?.len(), 5);
    Ok(())
}

/// The recommendations for the resources of these names, as they are kept.
async fn recommendations_of(
    pool: &PgPool,
    project_id: Uuid,
    names: &[&str],
) -> Result<Vec<Value>, AnyError> {
    let mut rows = load_recommendations(pool, project_id).await?;
    rows.retain(|row| {
        row["resourceName"]
            .as_str()
            .is_some_and(|name| names.contains(&name))
    });
    Ok(rows)
}

#[tokio::test]
async fn what_cannot_be_read_leaves_a_recommendation_as_it_was() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        or_skip!(fresh_clickhouse_tables(&["MetricItemV3", "CloudCostV1"]).await?);

    let now = Utc::now();
    let project_id = create_project(&pool).await?;
    let account_id = create_account(&pool, project_id, "aws", AWS_ACCOUNT).await?;
    let connection_id = create_connection(&pool, project_id, "aws", json!({}), json!({})).await?;
    let account_rows = HashMap::from([(AWS_ACCOUNT.to_string(), account_id)]);
    // Two machines and a database whose CPU has little to do. One machine needs its memory.
    let ec2_cpu = "amazonaws.com/aws/ec2/cpuutilization";
    let mut metrics = metric_series(
        project_id,
        "system.memory.utilization",
        json!({"resource.host.name": "host-ident-full", "state": "used"}),
        now,
        240,
        300,
        |_| 0.60,
    );
    let mut ids = HashMap::new();
    for (name, resource_type, arn, properties, metric, attributes) in [
        (
            "web",
            "AWS::EC2::Instance",
            "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000021",
            json!({"InstanceType": "m5.2xlarge"}),
            ec2_cpu,
            json!({"InstanceId": "i-0000000000000021"}),
        ),
        (
            "full",
            "AWS::EC2::Instance",
            "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000000022",
            json!({"InstanceType": "m5.2xlarge"}),
            ec2_cpu,
            json!({"InstanceId": "i-0000000000000022"}),
        ),
        (
            "shop",
            "AWS::RDS::DBInstance",
            "arn:aws:rds:us-east-1:123456789012:db:shop",
            json!({"DBInstanceClass": "db.m5.2xlarge"}),
            "amazonaws.com/aws/rds/cpuutilization",
            json!({"DBInstanceIdentifier": "shop"}),
        ),
    ] {
        let id = create_resource(
            &pool,
            project_id,
            connection_id,
            "aws",
            resource_type,
            name,
            AWS_ACCOUNT,
            "us-east-1",
            arn,
            properties,
            attributes.clone(),
            false,
        )
        .await?;
        ids.insert(name, id);
        metrics.extend(metric_series(
            project_id,
            metric,
            attributes,
            now,
            240,
            300,
            |_| 10.0,
        ));
        insert_daily_costs(
            &clickhouse,
            project_id,
            account_id,
            connection_id,
            "aws",
            AWS_ACCOUNT,
            arn,
            "USD",
            now,
            10,
            8.0,
        )
        .await?;
    }
    insert_metrics(&clickhouse, &metrics).await?;
    create_host(
        &pool,
        project_id,
        "full",
        "host-ident-full",
        "aws",
        AWS_ACCOUNT,
        "us-east-1",
        "i-0000000000000022",
    )
    .await?;
    let run = || {
        run_right_sizing(
            &pool,
            Some(&clickhouse),
            project_id,
            connection_id,
            "aws",
            &account_rows,
            now,
        )
    };
    let everything = ["web", "full", "shop"];

    let whole = run().await;
    assert_eq!((whole.kept, whole.unread), (2, 0), "{whole:?}");
    let kept = recommendations_of(&pool, project_id, &everything).await?;
    let saves = |row: &Value| row["monthlySavings"].as_f64().is_some_and(|usd| usd > 0.0);
    assert!(kept.len() == 2 && kept.iter().all(saves), "{kept:?}");

    // What the resources cost cannot be read: none is said to save nothing.
    clickhouse
        .execute("RENAME TABLE CloudCostV1 TO CloudCostV1Away")
        .await?;
    let no_costs = run().await;
    let counts = (no_costs.kept, no_costs.removed, no_costs.unread);
    assert_eq!(counts, (0, 0, 3), "{no_costs:?}");
    assert_eq!(
        recommendations_of(&pool, project_id, &everything).await?,
        kept
    );
    clickhouse
        .execute("RENAME TABLE CloudCostV1Away TO CloudCostV1")
        .await?;

    // Which hosts the machines are cannot be read: the one that needs its memory is not sized by
    // its CPU alone. A database is no host.
    sqlx::query(r#"ALTER TABLE "Host" RENAME TO "HostAway""#)
        .execute(&pool)
        .await?;
    let no_hosts = run().await;
    let counts = (no_hosts.kept, no_hosts.removed, no_hosts.unread);
    assert_eq!(counts, (1, 0, 2), "{no_hosts:?}");
    let machines = recommendations_of(&pool, project_id, &["web", "full"]).await?;
    assert!(
        machines.len() == 1 && kept.contains(&machines[0]),
        "{machines:?}"
    );
    sqlx::query(r#"ALTER TABLE "HostAway" RENAME TO "Host""#)
        .execute(&pool)
        .await?;

    // The readings cannot be read. The database was given a smaller size in the meantime: what
    // was said of the old one goes, readings or not.
    sqlx::query(r#"UPDATE "CloudResource" SET "cloudProperties" = $2 WHERE "_id" = $1"#)
        .bind(ids["shop"])
        .bind(json!({"DBInstanceClass": "db.m5.large"}))
        .execute(&pool)
        .await?;
    clickhouse
        .execute("RENAME TABLE MetricItemV3 TO MetricItemV3Away")
        .await?;
    let no_readings = run().await;
    let counts = (no_readings.kept, no_readings.removed, no_readings.unread);
    assert_eq!(counts, (0, 1, 3), "{no_readings:?}");
    assert_eq!(
        recommendations_of(&pool, project_id, &everything).await?,
        machines
    );
    clickhouse
        .execute("RENAME TABLE MetricItemV3Away TO MetricItemV3")
        .await?;

    // All of it can be read again.
    let again = run().await;
    assert_eq!((again.kept, again.unread), (1, 0), "{again:?}");
    assert_eq!(load_recommendations(&pool, project_id).await?.len(), 1);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 4: Azure PostgreSQL + GCP Compute Engine multi-cloud parity
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn azure_postgresql_and_gcp_gce_instance_right_sizing_end_to_end() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        or_skip!(fresh_clickhouse_tables(&["MetricItemV3", "CloudCostV1"]).await?);

    let now = Utc::now();
    let project_id = create_project(&pool).await?;

    // --- Azure PostgreSQL Flexible Server ---
    let az_account_id = create_account(&pool, project_id, "azure", AZURE_SUBSCRIPTION).await?;
    let az_conn_id = create_connection(&pool, project_id, "azure", json!({}), json!({})).await?;
    let az_arm_id = format!(
        "/subscriptions/{AZURE_SUBSCRIPTION}/resourceGroups/Prod/providers/Microsoft.DBforPostgreSQL/flexibleServers/orders-db"
    );
    let az_res = create_resource(
        &pool,
        project_id,
        az_conn_id,
        "azure",
        "Microsoft.DBforPostgreSQL/flexibleServers",
        "orders-db",
        AZURE_SUBSCRIPTION,
        "eastus",
        &az_arm_id,
        json!({"skuName": "Standard_D4s_v3"}),
        json!({"azure.resource_id": az_arm_id.to_lowercase(), "cloud.region": "eastus"}),
        false,
    )
    .await?;

    let mut az_metrics = Vec::new();
    let az_attrs = json!({"azure.resource_id": az_arm_id.to_lowercase(), "cloud.region": "eastus"});
    az_metrics.extend(metric_series(
        project_id,
        "azure_cpu_percent_average",
        az_attrs.clone(),
        now,
        14 * 24,
        300,
        |_| 12.0,
    ));
    az_metrics.extend(metric_series(
        project_id,
        "azure_cpu_percent_maximum",
        az_attrs.clone(),
        now,
        14 * 24,
        300,
        |_| 24.0,
    ));
    // 25% memory -> halving gives 50% <= 70%, quartering would give 100% > 70% -> 1-step shrink!
    az_metrics.extend(metric_series(
        project_id,
        "azure_memory_percent_average",
        az_attrs,
        now,
        14 * 24,
        300,
        |_| 25.0,
    ));
    insert_metrics(&clickhouse, &az_metrics).await?;
    // Azure costs in CloudCostV1 are keyed by lowercase ARM resourceId!
    insert_daily_costs(
        &clickhouse,
        project_id,
        az_account_id,
        az_conn_id,
        "azure",
        AZURE_SUBSCRIPTION,
        &az_arm_id.to_lowercase(),
        "EUR",
        now,
        30,
        20.0,
    )
    .await?;

    let az_accounts = HashMap::from([(AZURE_SUBSCRIPTION.to_lowercase(), az_account_id)]);
    let az_result = run_right_sizing(
        &pool,
        Some(&clickhouse),
        project_id,
        az_conn_id,
        "azure",
        &az_accounts,
        now,
    )
    .await;
    assert_eq!(az_result.judged, 1, "{az_result:?}");
    assert_eq!(az_result.kept, 1, "{az_result:?}");

    // --- GCP Compute Engine VM with Ops Agent memory ---
    let gcp_account_id = create_account(&pool, project_id, "gcp", GCP_PROJECT).await?;
    let gcp_conn_id = create_connection(&pool, project_id, "gcp", json!({}), json!({})).await?;
    let gcp_res_id = format!(
        "//compute.googleapis.com/projects/{GCP_PROJECT}/zones/us-central1-a/instances/worker-1"
    );
    let gcp_res = create_resource(
        &pool,
        project_id,
        gcp_conn_id,
        "gcp",
        "gce_instance",
        "worker-1",
        GCP_PROJECT,
        "us-central1",
        &gcp_res_id,
        json!({
            "machineType": format!("https://www.googleapis.com/compute/v1/projects/{GCP_PROJECT}/zones/us-central1-a/machineTypes/n2-standard-8")
        }),
        json!({"gcp.resource.instance_id": "99887766", "gcp.resource.zone": "us-central1-a"}),
        false,
    )
    .await?;

    let gcp_attrs =
        json!({"gcp.resource.instance_id": "99887766", "gcp.resource.zone": "us-central1-a"});
    let mut gcp_metrics = Vec::new();
    // GCP CPU is 0..1 ratio (scaled by toPercent = 100): 0.08 -> 8%!
    gcp_metrics.extend(metric_series(
        project_id,
        "compute.googleapis.com/instance/cpu/utilization",
        gcp_attrs.clone(),
        now,
        14 * 24,
        300,
        |_| 0.08,
    ));
    // GCP Ops Agent memory is already 0..100 percent (toPercent = 1) with `state = 'used'`: 14%!
    gcp_metrics.extend(metric_series(
        project_id,
        "agent.googleapis.com/memory/percent_used",
        json!({
            "gcp.resource.instance_id": "99887766",
            "gcp.resource.zone": "us-central1-a",
            "state": "used"
        }),
        now,
        14 * 24,
        300,
        |_| 14.0,
    ));
    insert_metrics(&clickhouse, &gcp_metrics).await?;
    insert_daily_costs(
        &clickhouse,
        project_id,
        gcp_account_id,
        gcp_conn_id,
        "gcp",
        GCP_PROJECT,
        &gcp_res_id,
        "USD",
        now,
        30,
        12.0,
    )
    .await?;

    let gcp_accounts = HashMap::from([(GCP_PROJECT.to_lowercase(), gcp_account_id)]);
    let gcp_result = run_right_sizing(
        &pool,
        Some(&clickhouse),
        project_id,
        gcp_conn_id,
        "gcp",
        &gcp_accounts,
        now,
    )
    .await;
    assert_eq!(gcp_result.judged, 1, "{gcp_result:?}");
    assert_eq!(gcp_result.kept, 1, "{gcp_result:?}");

    let recs = load_recommendations(&pool, project_id).await?;
    assert_eq!(recs.len(), 2, "{recs:#?}");

    let az_rec = find_rec(
        &recs,
        &format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{az_res}"),
    )
    .ok_or("missing Azure PostgreSQL recommendation")?;
    assert_eq!(az_rec["provider"], "azure");
    assert_eq!(az_rec["resourceType"], "PostgreSQL flexible server");
    assert_eq!(az_rec["currentConfiguration"], "Standard_D4s_v3");
    assert_eq!(az_rec["recommendedConfiguration"], "Standard_D2s_v3");
    assert_eq!(az_rec["currency"], "EUR");
    assert!(
        close(&az_rec["monthlyCost"], 608.75),
        "{}",
        az_rec["monthlyCost"]
    );
    assert!(
        close(&az_rec["monthlySavings"], 304.38),
        "{}",
        az_rec["monthlySavings"]
    );
    assert_eq!(az_rec["evidence"]["isSavingUpperBound"], json!(true));
    assert_eq!(az_rec["evidence"]["factor"], json!(2));
    assert_eq!(az_rec["evidence"]["memoryPeakPercent"], json!(25));
    assert!(az_rec["evidence"].get("memorySource").is_none());

    let gcp_rec = find_rec(
        &recs,
        &format!("{CLOUD_RIGHT_SIZING_RECOMMENDATION_PREFIX}{gcp_res}"),
    )
    .ok_or("missing GCP Compute Engine recommendation")?;
    assert_eq!(gcp_rec["provider"], "gcp");
    assert_eq!(gcp_rec["resourceType"], "Compute Engine instance");
    assert_eq!(gcp_rec["currentConfiguration"], "n2-standard-8");
    assert_eq!(gcp_rec["recommendedConfiguration"], "n2-standard-2");
    assert_eq!(gcp_rec["currency"], "USD");
    assert!(
        close(&gcp_rec["monthlyCost"], 365.25),
        "{}",
        gcp_rec["monthlyCost"]
    );
    assert!(
        close(&gcp_rec["monthlySavings"], 273.94),
        "{}",
        gcp_rec["monthlySavings"]
    );
    assert_eq!(gcp_rec["evidence"]["isSavingUpperBound"], json!(false));
    assert_eq!(gcp_rec["evidence"]["factor"], json!(4));
    assert_eq!(gcp_rec["evidence"]["memoryPeakPercent"], json!(14));
    assert!(gcp_rec["evidence"].get("memorySource").is_none());
    assert!(close(&gcp_rec["evidence"]["cpuP95Percent"], 8.0));

    Ok(())
}
