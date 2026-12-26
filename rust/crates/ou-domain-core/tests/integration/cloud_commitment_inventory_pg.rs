//! Live PostgreSQL + ClickHouse effect tests of cloud commitment inventory listing (#15767):
//! - AWS Savings Plans + Reserved Instances from Cost Explorer (30d & 7d) + `DescribeSavingsPlans`
//!   for queued renewals: creates `CloudCommitment` rows with exact terms/payments/figures, sets
//!   `savingsSummary.commitments.inventory`, evaluates expiry & under-use alerts immediately,
//!   removes gone commitments on a subsequent complete read while resolving orphaned alerts as
//!   `Gone` and preserving `alertState` on surviving commitments, and keeps existing rows when
//!   Cost Explorer refuses permission or `DescribeSavingsPlans` is denied;
//! - Azure tenant reservations and savings plans: creates `CloudCommitment` rows with utilization
//!   and calculated savings plan figures, handles partial permission refusal (reading the other
//!   list without pruning), and records `not-allowed` naming both roles when both are refused;
//! - Google Cloud Compute Engine commitments from Cloud Asset Inventory: creates `CloudCommitment`
//!   rows with formatted resources, term, monthly payment option, and vCPU quantity, and handles
//!   permission refusal cleanly.

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{testing::fresh_clickhouse, ClickHouseClient};
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_costs::azure_pacing::forget_pacers;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::NO_BREAK_SPACE;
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

const SECRET: &str = "cloud-commitment-inventory-test-secret";
const AWS_ACCOUNT: &str = "123456789012";
const AZURE_SUB: &str = "20000000-0000-0000-0000-000000000005";
const GCP_PROJECT: &str = "web-prod";
const PLAN_ARN: &str =
    "arn:aws:savingsplans::123456789012:savingsplan/0a1b2c3d-0000-4000-8000-0000000000a1";
const QUEUED_ARN: &str =
    "arn:aws:savingsplans::123456789012:savingsplan/0a1b2c3d-0000-4000-8000-0000000000a2";

fn fixed_now() -> Result<DateTime<Utc>, AnyError> {
    Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0)
        .single()
        .ok_or_else(|| "valid timestamp".into())
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn service_account_json() -> Result<String, AnyError> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der = key.as_der()?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    Ok(json!({
        "type": "service_account",
        "project_id": GCP_PROJECT,
        "client_email": "reader@web-prod.iam.gserviceaccount.com",
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

#[derive(Debug, Clone)]
struct SeenRequest {
    path: String,
    target: String,
    body: String,
}

#[derive(Default)]
struct FakeCloud {
    seen: Mutex<Vec<SeenRequest>>,
    // AWS responses
    aws_plans_30d: Mutex<Vec<Value>>,
    aws_plans_7d: Mutex<Vec<Value>>,
    aws_ri_ec2_30d: Mutex<Vec<Value>>,
    aws_ri_ec2_7d: Mutex<Vec<Value>>,
    aws_described_plans: Mutex<Vec<Value>>,
    aws_refuse_ce_inventory: Mutex<bool>,
    aws_refuse_describe_plans: Mutex<bool>,
    // Azure responses
    azure_reservations: Mutex<Vec<Value>>,
    azure_savings_plans: Mutex<Vec<Value>>,
    azure_refuse_reservations: Mutex<bool>,
    azure_refuse_savings_plans: Mutex<bool>,
    // GCP responses
    gcp_commitments: Mutex<Vec<Value>>,
    gcp_refuse_assets: Mutex<bool>,
}

fn xml(body: String) -> Response {
    (StatusCode::OK, [("content-type", "text/xml")], body).into_response()
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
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
    fake.seen.lock().push(SeenRequest {
        path: path.clone(),
        target: target.clone(),
        body: body.clone(),
    });

    // The connection's sign-in, and what each cloud has.
    if path.starts_with("/aws/sts/") {
        return xml(format!(
            "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::{AWS_ACCOUNT}:user/reader</Arn><UserId>AIDAREADER</UserId><Account>{AWS_ACCOUNT}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"
        ));
    }
    if target == "GraniteServiceVersion20100801.ListMetrics" {
        let is_of_vms = path == "/aws/monitoring/us-east-1/" && body.contains("AWS/EC2");
        let vm = json!({
            "Namespace": "AWS/EC2",
            "MetricName": "CPUUtilization",
            "Dimensions": [{ "Name": "InstanceId", "Value": "i-0000000000000001" }],
        });
        let metrics = if is_of_vms { json!([vm]) } else { json!([]) };
        return json_response(StatusCode::OK, json!({ "Metrics": metrics }));
    }
    if path.ends_with("/oauth2/v2.0/token") || path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({"access_token": "fake-token", "token_type": "Bearer", "expires_in": 3600}),
        );
    }
    if path == format!("/gcp-monitoring/projects/{GCP_PROJECT}/timeSeries") {
        return json_response(StatusCode::OK, json!({}));
    }
    if path == "/azure/subscriptions" && method == Method::GET {
        return json_response(
            StatusCode::OK,
            json!({"value": [
                {"subscriptionId": AZURE_SUB, "displayName": "Production", "state": "Enabled"}
            ]}),
        );
    }
    if path == format!("/azure/subscriptions/{AZURE_SUB}/resources") {
        return json_response(
            StatusCode::OK,
            json!({"value": [{"id": format!("/subscriptions/{AZURE_SUB}/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01"), "name": "web-01", "type": "Microsoft.Compute/virtualMachines", "location": "westus"}]}),
        );
    }

    // AWS Cost Explorer daily costs (runs every 12h alongside savings).
    if target == "AWSInsightsIndexService.GetCostAndUsage" {
        return json_response(StatusCode::OK, json!({"ResultsByTime": []}));
    }
    // AWS Cost Optimization Hub
    if target == "CostOptimizationHubService.ListRecommendations" {
        return json_response(StatusCode::OK, json!({"items": []}));
    }
    // AWS Cost Explorer summary commitments
    if target == "AWSInsightsIndexService.GetSavingsPlansCoverage" {
        return json_response(
            StatusCode::OK,
            json!({"SavingsPlansCoverages": [{"Coverage": {"SpendCoveredBySavingsPlans": "800", "OnDemandCost": "200"}}]}),
        );
    }
    if target == "AWSInsightsIndexService.GetSavingsPlansUtilization" {
        return json_response(
            StatusCode::OK,
            json!({"Total": {"Utilization": {"TotalCommitment": "750", "UnusedCommitment": "10"}}}),
        );
    }
    if target == "AWSInsightsIndexService.GetReservationCoverage" {
        return json_response(
            StatusCode::OK,
            json!({"Total": {"CoverageCost": {"OnDemandCost": "50"}}}),
        );
    }
    // AWS Cost Explorer per-commitment inventory
    if target == "AWSInsightsIndexService.GetSavingsPlansUtilizationDetails" {
        if *fake.aws_refuse_ce_inventory.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"__type": "AccessDeniedException", "Message": "User is not authorized to perform: ce:GetSavingsPlansUtilizationDetails"}),
            );
        }
        let req: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let is_week = req["TimePeriod"]["Start"] == "2026-11-12"
            || req["TimePeriod"]["Start"] == "2026-11-13";
        let details = if is_week {
            fake.aws_plans_7d.lock().clone()
        } else {
            fake.aws_plans_30d.lock().clone()
        };
        return json_response(
            StatusCode::OK,
            json!({"SavingsPlansUtilizationDetails": details}),
        );
    }
    if target == "AWSInsightsIndexService.GetReservationUtilization" {
        let req: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        if req.get("GroupBy").is_none() {
            return json_response(
                StatusCode::OK,
                json!({"Total": {"OnDemandCostOfRIHoursUsed": "200", "TotalAmortizedFee": "120", "RICostForUnusedHours": "5"}}),
            );
        }
        if *fake.aws_refuse_ce_inventory.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"__type": "AccessDeniedException", "Message": "User is not authorized to perform: ce:GetReservationUtilization"}),
            );
        }
        let services = req["Filter"]["Dimensions"]["Values"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if services == vec![json!("Amazon Elastic Compute Cloud - Compute")] {
            let is_week = req["TimePeriod"]["Start"] == "2026-11-12"
                || req["TimePeriod"]["Start"] == "2026-11-13";
            let groups = if is_week {
                fake.aws_ri_ec2_7d.lock().clone()
            } else {
                fake.aws_ri_ec2_30d.lock().clone()
            };
            return json_response(
                StatusCode::OK,
                json!({"UtilizationsByTime": [{"Groups": groups}]}),
            );
        }
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"__type": "DataUnavailableException", "Message": "Data is not available."}),
        );
    }
    // AWS Savings Plans REST API
    if path.ends_with("/DescribeSavingsPlans") {
        if *fake.aws_refuse_describe_plans.lock() {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({"message": "User is not authorized to perform: savingsplans:DescribeSavingsPlans"}),
            );
        }
        return json_response(
            StatusCode::OK,
            json!({"savingsPlans": fake.aws_described_plans.lock().clone()}),
        );
    }

    // Azure Advisor & Cost Management
    if path.ends_with("/providers/Microsoft.Advisor/recommendations") {
        return json_response(StatusCode::OK, json!({"value": []}));
    }
    if path.contains("/providers/Microsoft.CostManagement/query") {
        return (
            StatusCode::OK,
            [("x-ms-ratelimit-microsoft.costmanagement-qpu-consumed", "1")],
            axum::Json(json!({"properties": {"columns": [], "rows": []}})),
        )
            .into_response();
    }
    // Azure tenant commitment inventory
    if path == "/azure/providers/Microsoft.Capacity/reservations" {
        if *fake.azure_refuse_reservations.lock() {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({"error": {"code": "AuthorizationFailed", "message": "Does not have authorization to perform action 'Microsoft.Capacity/reservations/read'."}}),
            );
        }
        return json_response(
            StatusCode::OK,
            json!({"value": fake.azure_reservations.lock().clone()}),
        );
    }
    if path == "/azure/providers/Microsoft.BillingBenefits/savingsPlans" {
        if *fake.azure_refuse_savings_plans.lock() {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({"error": {"code": "AuthorizationFailed", "message": "Does not have authorization to perform action 'Microsoft.BillingBenefits/savingsPlans/read'."}}),
            );
        }
        return json_response(
            StatusCode::OK,
            json!({"value": fake.azure_savings_plans.lock().clone()}),
        );
    }

    // GCP Recommender & Asset Inventory
    if path.starts_with("/gcp-recommender/") {
        return json_response(StatusCode::OK, json!({"recommendations": []}));
    }
    if path == format!("/gcp-asset/projects/{GCP_PROJECT}/assets") {
        if *fake.gcp_refuse_assets.lock() {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({"error": {"code": 403, "message": "Permission 'cloudasset.assets.listResource' denied", "status": "PERMISSION_DENIED"}}),
            );
        }
        let assets: Vec<Value> = fake
            .gcp_commitments
            .lock()
            .iter()
            .map(|data| json!({"assetType": "compute.googleapis.com/Commitment", "resource": {"data": data}}))
            .collect();
        return json_response(StatusCode::OK, json!({"assets": assets}));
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

struct World {
    pool: PgPool,
    fake: Arc<FakeCloud>,
    reading: CloudReading,
    project_id: Uuid,
    resolved_state_id: Uuid,
}

async fn setup_world(pool: PgPool, clickhouse: ClickHouseClient) -> Result<World, AnyError> {
    let (fake, base) = start_fake_cloud().await?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Commitments', $2)"#,
    )
    .bind(project_id)
    .bind(format!("commitments-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Alert states & severity so `CommitmentEvaluator` creates and resolves real `Alert` rows.
    let created_state_id = Uuid::new_v4();
    let resolved_state_id = Uuid::new_v4();
    for (id, name, is_created, is_resolved, order) in [
        (created_state_id, "Triggered", true, false, 1),
        (resolved_state_id, "Resolved", false, true, 2),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState", "order")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, FALSE, $5, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(is_created)
        .bind(is_resolved)
        .bind(order)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Warning', 'warning', '#f59e0b', 2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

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
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone())
        .with_pubsub(cache)
        .with_clickhouse(clickhouse);
    let reading = CloudReading {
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
        fake,
        reading,
        project_id,
        resolved_state_id,
    })
}

impl World {
    async fn add_account(&self, provider: &str, account_id: &str) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId")
               VALUES ($1, 1, $2, $3, $4, $3)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(account_id)
        .bind(provider)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn add_connection(
        &self,
        provider: &str,
        config: Value,
        secrets: Value,
        pull_state: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
                   "config", "secrets", "pullState", "isEnabled")
               VALUES ($1, 1, $2, $3, $3, $4, $5, $6, TRUE)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
        .bind(pull_state)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn read(&self, connection_id: Uuid, now: DateTime<Utc>) -> Result<Value, AnyError> {
        let ran = read_single_cloud_connection(
            &self.pool,
            connection_id,
            SECRET,
            Some(&self.reading),
            now,
        )
        .await?;
        assert!(ran, "connection read should run");
        let row = sqlx::query(
            r#"SELECT "lastError", "lastPullResult" FROM "CloudConnection" WHERE "_id" = $1"#,
        )
        .bind(connection_id)
        .fetch_one(&self.pool)
        .await?;
        let last_error: Option<String> = row.try_get("lastError")?;
        assert_eq!(last_error, None, "unexpected connection read error");
        Ok(row
            .try_get::<Option<Value>, _>("lastPullResult")?
            .unwrap_or(Value::Null))
    }

    async fn commitments(&self) -> Result<Vec<Value>, AnyError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "cloudAccountId", "provider", "commitmentId", "kind", "name",
                      "commitmentType", "covers", "region", "scope", "appliesTo", "termMonths",
                      "paymentOption", "startsAt", "endsAt", "state", "isAutoRenew",
                      "hourlyCommitment"::float8 AS "hourlyCommitment",
                      "quantity"::float8 AS "quantity",
                      "upfrontCost"::float8 AS "upfrontCost",
                      "recurringHourlyCost"::float8 AS "recurringHourlyCost",
                      "currency",
                      "utilizationPercent"::float8 AS "utilizationPercent",
                      "weekUtilizationPercent"::float8 AS "weekUtilizationPercent",
                      "figures", "alertState", "lastSeenAt"
               FROM "CloudCommitment"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "commitmentId""#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::new();
        for row in rows {
            out.push(json!({
                "id": row.try_get::<Uuid, _>("_id")?.to_string(),
                "cloudAccountId": row.try_get::<Uuid, _>("cloudAccountId")?.to_string(),
                "provider": row.try_get::<String, _>("provider")?,
                "commitmentId": row.try_get::<String, _>("commitmentId")?,
                "kind": row.try_get::<String, _>("kind")?,
                "name": row.try_get::<String, _>("name")?,
                "commitmentType": row.try_get::<Option<String>, _>("commitmentType")?,
                "covers": row.try_get::<Option<String>, _>("covers")?,
                "region": row.try_get::<Option<String>, _>("region")?,
                "scope": row.try_get::<Option<String>, _>("scope")?,
                "appliesTo": row.try_get::<Option<String>, _>("appliesTo")?,
                "termMonths": row.try_get::<Option<i32>, _>("termMonths")?,
                "paymentOption": row.try_get::<Option<String>, _>("paymentOption")?,
                "startsAt": row.try_get::<Option<DateTime<Utc>>, _>("startsAt")?.map(iso),
                "endsAt": row.try_get::<Option<DateTime<Utc>>, _>("endsAt")?.map(iso),
                "state": row.try_get::<String, _>("state")?,
                "isAutoRenew": row.try_get::<Option<bool>, _>("isAutoRenew")?,
                "hourlyCommitment": row.try_get::<Option<f64>, _>("hourlyCommitment")?,
                "quantity": row.try_get::<Option<f64>, _>("quantity")?,
                "upfrontCost": row.try_get::<Option<f64>, _>("upfrontCost")?,
                "recurringHourlyCost": row.try_get::<Option<f64>, _>("recurringHourlyCost")?,
                "currency": row.try_get::<String, _>("currency")?,
                "utilizationPercent": row.try_get::<Option<f64>, _>("utilizationPercent")?,
                "weekUtilizationPercent": row.try_get::<Option<f64>, _>("weekUtilizationPercent")?,
                "figures": row.try_get::<Option<Value>, _>("figures")?,
                "alertState": row.try_get::<Option<Value>, _>("alertState")?,
                "lastSeenAt": row.try_get::<Option<DateTime<Utc>>, _>("lastSeenAt")?.map(iso),
            }));
        }
        Ok(out)
    }

    async fn savings_summary(&self, account_row: Uuid) -> Result<Value, AnyError> {
        Ok(sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "savingsSummary" FROM "CloudAccount" WHERE "_id" = $1"#,
        )
        .bind(account_row)
        .fetch_one(&self.pool)
        .await?
        .unwrap_or(Value::Null))
    }

    async fn alert_state_of(&self, alert_id: Uuid) -> Result<Uuid, AnyError> {
        Ok(
            sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
                .bind(alert_id)
                .fetch_one(&self.pool)
                .await?,
        )
    }
}

fn aws_plan_detail(utilization: &str, total: &str, unused: &str) -> Value {
    json!({
        "SavingsPlanArn": PLAN_ARN,
        "Attributes": {
            "AccountId": AWS_ACCOUNT,
            "StartDateTime": "2025-12-10T00:00:00.000Z",
            "EndDateTime": "2026-12-10T00:00:00.000Z",
            "PaymentOption": "All Upfront",
            "PurchaseTerm": "1yr",
            "RecurringHourlyFee": "0",
            "SavingsPlansType": "ComputeSavingsPlans",
            "UpfrontFee": "87600",
        },
        "Utilization": {
            "TotalCommitment": total,
            "UsedCommitment": (total.parse::<f64>().unwrap_or(0.0) - unused.parse::<f64>().unwrap_or(0.0)).to_string(),
            "UnusedCommitment": unused,
            "UtilizationPercentage": utilization,
        },
        "Savings": {
            "NetSavings": "2700",
            "OnDemandCostEquivalent": "9900",
        },
        "AmortizedCommitment": {
            "TotalAmortizedCommitment": total,
        },
    })
}

fn aws_ri_group(utilization: f64, total_fee: &str, unused: &str) -> Value {
    json!({
        "Attributes": {
            "": AWS_ACCOUNT,
            "AvailabilityZone": "us-east-1a",
            "StartDateTime": "2024-09-20T04:06:03.000Z",
            "EndDateTime": "2027-09-20T04:06:02.000Z",
            "InstanceType": "m5.large",
            "NumberOfInstances": "3",
            "OfferingType": "Standard",
            "Platform": "Linux/UNIX",
            "Region": "us-east-1",
            "SubscriptionId": "353571154",
            "SubscriptionStatus": "Active",
            "SubscriptionType": "Partial Upfront",
        },
        "Key": "SUBSCRIPTION_ID",
        "Value": "353571154",
        "Utilization": {
            "UtilizationPercentage": utilization,
            "TotalAmortizedFee": total_fee,
            "AmortizedUpfrontFee": "45",
            "AmortizedRecurringFee": "45",
            "RICostForUnusedHours": unused,
            "OnDemandCostOfRIHoursUsed": "81",
            "NetRISavings": "-9",
        },
    })
}

#[tokio::test]
async fn aws_commitments_are_listed_alerted_pruned_and_kept_on_refusal() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = setup_world(pool, clickhouse).await?;
    let now = fixed_now()?;
    let account_row = w.add_account("aws", AWS_ACCOUNT).await?;

    // Active Savings Plan ending in 20 days (no renewal queued yet -> raises expiry-30 alert),
    // queued Savings Plan far in the future (not a renewal of it), and an under-used RI (55% 7d -> raises under-use alert).
    *w.fake.aws_plans_30d.lock() = vec![aws_plan_detail("100", "7200", "0")];
    *w.fake.aws_plans_7d.lock() = vec![aws_plan_detail("100", "1680", "0")];
    *w.fake.aws_ri_ec2_30d.lock() = vec![aws_ri_group(60.0, "90", "36")];
    *w.fake.aws_ri_ec2_7d.lock() = vec![aws_ri_group(55.0, "21", "9.45")];
    *w.fake.aws_described_plans.lock() = vec![
        json!({
            "savingsPlanArn": PLAN_ARN,
            "savingsPlanId": "plan-active",
            "state": "active",
            "start": "2025-12-10T00:00:00.000Z",
            "end": "2026-12-10T00:00:00.000Z",
            "commitment": "10.0",
            "upfrontPaymentAmount": "87600.0",
            "recurringPaymentAmount": "0.0",
            "paymentOption": "All Upfront",
            "termDurationInSeconds": 31_536_000,
            "savingsPlanType": "Compute",
            "currency": "USD",
        }),
        json!({
            "savingsPlanArn": QUEUED_ARN,
            "savingsPlanId": "plan-future",
            "state": "queued",
            "start": "2027-06-01T00:00:00.000Z",
            "end": "2028-06-01T00:00:00.000Z",
            "commitment": "8.0",
            "upfrontPaymentAmount": "0.0",
            "recurringPaymentAmount": "8.0",
            "paymentOption": "No Upfront",
            "termDurationInSeconds": 31_536_000,
            "savingsPlanType": "Compute",
            "currency": "USD",
        }),
    ];

    let connection = w
        .add_connection(
            "aws",
            json!({"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER0000000001"}),
            json!({"secretAccessKey": "reader-secret"}),
            json!({
                "inventoryListedAt": iso(now),
                "costsReadAt": iso(now),
                "costsVersion": 4,
            }),
        )
        .await?;

    let first = w.read(connection, now).await?;
    assert_eq!(first["warnings"], json!([]), "{first}");

    // Verify exact AWS API requests: 30d + 7d for Savings Plans and EC2 RIs, 30d-only for the
    // other 4 services (6 RI calls total), and POST /DescribeSavingsPlans with the 3 states.
    {
        let seen = w.fake.seen.lock();
        let sp_details: Vec<&SeenRequest> = seen
            .iter()
            .filter(|r| r.target == "AWSInsightsIndexService.GetSavingsPlansUtilizationDetails")
            .collect();
        assert_eq!(sp_details.len(), 2);
        let ri_details: Vec<&SeenRequest> = seen
            .iter()
            .filter(|r| {
                r.target == "AWSInsightsIndexService.GetReservationUtilization"
                    && r.body.contains("SUBSCRIPTION_ID")
            })
            .collect();
        assert_eq!(ri_details.len(), 6);
        let described: Vec<&SeenRequest> = seen
            .iter()
            .filter(|r| r.path.ends_with("/DescribeSavingsPlans"))
            .collect();
        assert_eq!(described.len(), 1);
        let described_body: Value = serde_json::from_str(&described[0].body)?;
        assert_eq!(
            described_body["states"],
            json!(["active", "queued", "payment-pending"])
        );
    }

    // Account summary carries commitment inventory status.
    let summary = w.savings_summary(account_row).await?;
    assert_eq!(
        summary["commitments"]["inventory"],
        json!({"state": "reading"}),
        "{summary}"
    );

    // Three rows created with exact terms, figures, and alert states from `evaluate_project`.
    let rows = w.commitments().await?;
    assert_eq!(rows.len(), 3, "{rows:?}");

    let active_plan = rows
        .iter()
        .find(|r| r["commitmentId"] == PLAN_ARN)
        .ok_or("active plan row")?;
    assert_eq!(active_plan["name"], "plan-active");
    assert_eq!(active_plan["kind"], "savings-plans");
    assert_eq!(active_plan["termMonths"], json!(12));
    assert_eq!(active_plan["paymentOption"], "all-upfront");
    assert_eq!(active_plan["hourlyCommitment"], json!(10.0));
    assert_eq!(active_plan["upfrontCost"], json!(87600.0));
    assert_eq!(active_plan["figures"]["commitmentCost"], json!(7200));
    let expiry_alert_id: Uuid = active_plan["alertState"]["expiryAlertId"]
        .as_str()
        .ok_or("expiry alert raised on active plan")?
        .parse()?;

    let queued_plan = rows
        .iter()
        .find(|r| r["commitmentId"] == QUEUED_ARN)
        .ok_or("queued plan row")?;
    assert_eq!(queued_plan["state"], "queued");
    assert_eq!(queued_plan["figures"], Value::Null);
    assert_eq!(queued_plan["alertState"], Value::Null);

    let ri = rows
        .iter()
        .find(|r| r["commitmentId"] == "Amazon Elastic Compute Cloud - Compute/353571154")
        .ok_or("ri row")?;
    assert_eq!(ri["covers"], "3 × m5.large, Linux/UNIX, us-east-1a");
    assert_eq!(ri["termMonths"], json!(36));
    assert_eq!(ri["paymentOption"], "partial-upfront");
    assert_eq!(ri["weekUtilizationPercent"], json!(55.0));
    let under_use_alert_id: Uuid = ri["alertState"]["underUseAlertId"]
        .as_str()
        .ok_or("under-use alert raised on RI")?
        .parse()?;

    // Day 2: active plan is gone, RI recovered to 92% -> gone plan removed, its expiry alert
    // resolved as Gone, RI's under-use alert resolved as recovered and alertState updated.
    w.fake.aws_plans_30d.lock().clear();
    w.fake.aws_plans_7d.lock().clear();
    let queued_only = w.fake.aws_described_plans.lock()[1].clone();
    *w.fake.aws_described_plans.lock() = vec![queued_only];
    *w.fake.aws_ri_ec2_7d.lock() = vec![aws_ri_group(92.0, "21", "1.68")];

    let day2 = now + Duration::hours(25);
    let second = w.read(connection, day2).await?;
    assert_eq!(second["warnings"], json!([]), "{second}");

    let rows_after = w.commitments().await?;
    assert_eq!(rows_after.len(), 2, "{rows_after:?}");
    assert!(rows_after.iter().all(|r| r["commitmentId"] != PLAN_ARN));
    assert_eq!(
        w.alert_state_of(expiry_alert_id).await?,
        w.resolved_state_id
    );
    assert_eq!(
        w.alert_state_of(under_use_alert_id).await?,
        w.resolved_state_id
    );
    let ri_after = rows_after
        .iter()
        .find(|r| r["commitmentId"] == "Amazon Elastic Compute Cloud - Compute/353571154")
        .ok_or("ri after")?;
    assert_eq!(ri_after["weekUtilizationPercent"], json!(92.0));
    assert_eq!(ri_after["alertState"], json!({"expiryThresholds": []}));

    // Day 3: Savings Plans API refused (403), Cost Explorer still works -> RI still listed,
    // warning mentions savingsplans:DescribeSavingsPlans.
    *w.fake.aws_refuse_describe_plans.lock() = true;
    let day3 = day2 + Duration::hours(25);
    let third = w.read(connection, day3).await?;
    assert!(
        third["warnings"]
            .to_string()
            .contains("savingsplans:DescribeSavingsPlans"),
        "{third}"
    );
    let summary_day3 = w.savings_summary(account_row).await?;
    assert_eq!(
        summary_day3["commitments"]["inventory"]["state"], "reading",
        "{summary_day3}"
    );
    assert!(
        summary_day3["commitments"]["inventory"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("savingsplans:DescribeSavingsPlans"),
        "{summary_day3}"
    );

    // Day 4: Cost Explorer inventory refused (AccessDenied) -> existing rows stay untouched,
    // inventory state is not-allowed.
    *w.fake.aws_refuse_ce_inventory.lock() = true;
    let count_before = w.commitments().await?.len();
    let day4 = day3 + Duration::hours(25);
    let fourth = w.read(connection, day4).await?;
    assert!(
        fourth["warnings"]
            .to_string()
            .contains("ce:GetSavingsPlansUtilizationDetails"),
        "{fourth}"
    );
    assert_eq!(w.commitments().await?.len(), count_before);
    let summary_day4 = w.savings_summary(account_row).await?;
    assert_eq!(
        summary_day4["commitments"]["inventory"]["state"], "not-allowed",
        "{summary_day4}"
    );
    Ok(())
}

#[tokio::test]
async fn azure_commitments_support_full_partial_and_refused_tenant_lists() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = setup_world(pool, clickhouse).await?;
    forget_pacers();
    let now = fixed_now()?;
    let account_row = w.add_account("azure", AZURE_SUB).await?;

    *w.fake.azure_reservations.lock() = vec![json!({
        "name": "ord/res",
        "id": "/providers/microsoft.capacity/reservationOrders/ord/reservations/res",
        "location": "westus",
        "sku": { "name": "Standard_D1" },
        "properties": {
            "appliedScopeType": "Shared",
            "displayName": "VM_RI_Prod",
            "effectiveDateTime": "2024-12-21T22:46:32.7632798Z",
            "expiryDateTime": "2027-12-21T22:46:32.7632798Z",
            "provisioningState": "Succeeded",
            "quantity": 2,
            "renew": false,
            "reservedResourceType": "VirtualMachines",
            "term": "P3Y",
            "utilization": {
                "aggregates": [
                    { "grain": 7, "value": 88 },
                    { "grain": 30, "value": 91.5 }
                ]
            }
        }
    })];
    *w.fake.azure_savings_plans.lock() = vec![json!({
        "name": "ord/sp",
        "id": "/providers/microsoft.billingbenefits/savingsPlanOrders/ord/savingsPlans/sp",
        "sku": { "name": "Compute_Savings_Plan" },
        "properties": {
            "appliedScopeType": "Single",
            "appliedScopeProperties": {
                "displayName": "Production",
                "subscriptionId": format!("/subscriptions/{AZURE_SUB}")
            },
            "commitment": { "amount": 0.5, "currencyCode": "USD", "grain": "Hourly" },
            "displayName": "Compute_SP_Prod",
            "effectiveDateTime": "2025-10-19T18:05:37.1034288Z",
            "expiryDateTime": "2027-10-19T18:05:36.5252231Z",
            "provisioningState": "Succeeded",
            "billingPlan": "P1M",
            "renew": false,
            "term": "P1Y",
            "utilization": {
                "aggregates": [
                    { "grain": 7, "value": 78 },
                    { "grain": 30, "value": 78.12 }
                ]
            }
        }
    })];

    let connection = w
        .add_connection(
            "azure",
            json!({
                "tenantId": "6f2b5c3a-1d4e-4f8a-9b7c-2e1d0a9b8c7d",
                "clientId": "2c1b0a9f-8e7d-4c6b-a5f4-e3d2c1b0a9f8",
            }),
            json!({"clientSecret": "app-secret"}),
            json!({
                "inventoryListedAt": iso(now),
                "costsReadAt": iso(now),
                "costsVersion": 4,
            }),
        )
        .await?;

    let first = w.read(connection, now).await?;
    assert_eq!(first["warnings"], json!([]), "{first}");

    let rows = w.commitments().await?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let sp = rows
        .iter()
        .find(|r| r["name"] == "Compute_SP_Prod")
        .ok_or("savings plan row")?;
    assert_eq!(sp["kind"], "savings-plans");
    assert_eq!(sp["hourlyCommitment"], json!(0.5));
    assert_eq!(sp["figures"]["weekCommitmentCost"], json!(84));
    assert_eq!(sp["figures"]["weekUnusedCost"], json!(18.48));
    assert!(sp["alertState"]["underUseAlertId"].is_string());

    let res = rows
        .iter()
        .find(|r| r["name"] == "VM_RI_Prod")
        .ok_or("reservation row")?;
    assert_eq!(res["covers"], "2 × Standard_D1");
    assert_eq!(res["termMonths"], json!(36));

    // Partial refusal: reservations 403, savings plans 200 -> incomplete list does NOT prune
    // existing reservation, warning names Reservations Reader.
    *w.fake.azure_refuse_reservations.lock() = true;
    forget_pacers();
    let day2 = now + Duration::hours(25);
    let second = w.read(connection, day2).await?;
    assert!(
        second["warnings"]
            .to_string()
            .contains("Reservations Reader"),
        "{second}"
    );
    assert_eq!(w.commitments().await?.len(), 2);
    let summary_day2 = w.savings_summary(account_row).await?;
    assert_eq!(
        summary_day2["commitments"]["inventory"]["state"], "reading",
        "{summary_day2}"
    );
    assert!(
        summary_day2["commitments"]["inventory"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Reservations Reader"),
        "{summary_day2}"
    );

    // Both refused -> not-allowed naming both roles; existing rows kept.
    *w.fake.azure_refuse_savings_plans.lock() = true;
    forget_pacers();
    let day3 = day2 + Duration::hours(25);
    let third = w.read(connection, day3).await?;
    let warning_text = third["warnings"].to_string();
    assert!(warning_text.contains("Reservations Reader"), "{third}");
    assert!(warning_text.contains("Savings plan Reader"), "{third}");
    assert_eq!(w.commitments().await?.len(), 2);
    let summary_day3 = w.savings_summary(account_row).await?;
    assert_eq!(
        summary_day3["commitments"]["inventory"]["state"], "not-allowed",
        "{summary_day3}"
    );
    Ok(())
}

#[tokio::test]
async fn gcp_commitments_are_listed_from_cloud_asset_inventory_and_refusal_is_recorded(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let w = setup_world(pool, clickhouse).await?;
    let now = fixed_now()?;
    let account_row = w.add_account("gcp", GCP_PROJECT).await?;

    *w.fake.gcp_commitments.lock() = vec![json!({
        "name": "e2-commitment-web",
        "region": "https://www.googleapis.com/compute/v1/projects/web-prod/regions/us-central1",
        "selfLink": "https://www.googleapis.com/compute/v1/projects/web-prod/regions/us-central1/commitments/e2-commitment-web",
        "status": "ACTIVE",
        "plan": "THIRTY_SIX_MONTH",
        "startTimestamp": "2024-01-15T00:00:00.000-08:00",
        "endTimestamp": "2026-12-10T00:00:00.000Z",
        "resources": [
            { "type": "VCPU", "amount": "96" },
            { "type": "MEMORY", "amount": "393216" }
        ],
        "type": "GENERAL_PURPOSE_E2",
        "category": "MACHINE",
        "autoRenew": false
    })];

    let connection = w
        .add_connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT}),
            json!({"serviceAccountJson": service_account_json()?}),
            json!({
                "inventoryListedAt": iso(now),
                "costsReadAt": iso(now),
                "costsVersion": 4,
            }),
        )
        .await?;

    let first = w.read(connection, now).await?;
    let rows = w.commitments().await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["provider"], "gcp");
    assert_eq!(rows[0]["kind"], "committed-use-discounts");
    assert_eq!(rows[0]["name"], "e2-commitment-web");
    assert_eq!(
        rows[0]["covers"],
        format!("96{NO_BREAK_SPACE}vCPU, 384{NO_BREAK_SPACE}GB memory")
    );
    assert_eq!(rows[0]["termMonths"], json!(36));
    assert_eq!(rows[0]["paymentOption"], "no-upfront");
    assert_eq!(rows[0]["quantity"], json!(96.0));
    assert_eq!(rows[0]["figures"], Value::Null);
    // Ends in 20 days -> expiry-30 alert raised immediately by `evaluate_project`.
    assert!(rows[0]["alertState"]["expiryAlertId"].is_string());

    let summary = w.savings_summary(account_row).await?;
    assert_eq!(
        summary["commitments"]["inventory"],
        json!({"state": "reading"}),
        "{summary} / {first}"
    );

    // Refused Cloud Asset Viewer -> keeps row, warns with roles/cloudasset.viewer, marks not-allowed.
    *w.fake.gcp_refuse_assets.lock() = true;
    let day2 = now + Duration::hours(25);
    let second = w.read(connection, day2).await?;
    assert!(
        second["warnings"]
            .to_string()
            .contains("roles/cloudasset.viewer"),
        "{second}"
    );
    assert_eq!(w.commitments().await?.len(), 1);
    let summary_day2 = w.savings_summary(account_row).await?;
    assert_eq!(
        summary_day2["commitments"]["inventory"]["state"], "not-allowed",
        "{summary_day2}"
    );
    Ok(())
}
