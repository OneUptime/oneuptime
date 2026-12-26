//! Live PostgreSQL + ClickHouse tests of OneUptime AI on cloud savings
//! (`cloud_savings::ai`, #15769) — both standalone and wired inside `CloudConnection:Read`
//! (`CloudConnectionLanes.runSavings`):
//!
//! - end-to-end via `read_single_cloud_connection`: expires `Proposed` actions whose
//!   recommendations vanished, queues `Applying` (`origin = "Rule"`, `nextStepAt = now`) for
//!   tag-confirmed non-production resources within the rule's limit, proposes (with exact reason
//!   summary and `CloudResourceFeed` / `CloudAccountFeed` `SavingsActionProposed` entries) for
//!   production and label-only non-production resources (#11347), skips actions disallowed by the
//!   connection's `savingsActionsAccess`, and stays idempotent on repeat passes;
//! - `Project.enableAi = false`: still expires gone proposals while proposing/making nothing;
//! - defaults (no rules -> propose all), `Off` rule beating `WithoutAsking`, monthly limit
//!   demoting to `Proposed` (`OverLimit`), hourly circuit breaker after 10 unattended changes
//!   (`CircuitBreaker`), and the 30-day quiet period after dismissal.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{testing::fresh_clickhouse_tables, ClickHouseClient};
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::ai::{
    count_changes_without_asking_this_hour, evaluate_accounts, SavingsAiOutcome, SavingsAiReason,
    TRIGGER_ENTITY_CLOUD_SAVING,
};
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
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-savings-ai-test-secret";
const AWS_ACCOUNT: &str = "123456789012";

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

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
            json!({ "items": fake.recommendations.lock().clone() })
        }
        "AWSInsightsIndexService.GetCostAndUsage" => json!({ "ResultsByTime": [] }),
        "AWSInsightsIndexService.GetSavingsPlansCoverage" => json!({ "SavingsPlansCoverages": [] }),
        "AWSInsightsIndexService.GetSavingsPlansUtilization" => json!({ "Total": {} }),
        "AWSInsightsIndexService.GetReservationCoverage" => json!({ "Total": {} }),
        "AWSInsightsIndexService.GetReservationUtilization" => json!({ "Total": {} }),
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

fn hub_item(id: &str, action: &str, savings: f64, arn: &str, from: &str, to: &str) -> Value {
    json!({
        "recommendationId": id,
        "accountId": AWS_ACCOUNT,
        "region": "us-east-1",
        "resourceId": arn,
        "resourceArn": arn,
        "currentResourceType": "Ec2Instance",
        "actionType": action,
        "currentResourceSummary": from,
        "recommendedResourceSummary": to,
        "estimatedMonthlySavings": savings,
        "estimatedMonthlyCost": 240.0,
        "currencyCode": "USD",
        "implementationEffort": "VeryLow",
    })
}

async fn create_project(pool: &PgPool, enable_ai: bool) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let slug = format!("proj-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "isBlocked",
               "requireSsoForLogin", "isFeatureFlagMonitorGroupsEnabled", "workflowRunsInLast30Days")
           VALUES ($1, 1, $2, $2, $3, FALSE, FALSE, FALSE, 0)"#,
    )
    .bind(id)
    .bind(&slug)
    .bind(enable_ai)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn create_connection(
    pool: &PgPool,
    project_id: Uuid,
    config: Value,
    secrets: Value,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let name = format!("conn-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
               ("_id", "version", "projectId", "name", "provider", "isEnabled",
                "config", "secrets")
           VALUES ($1, 1, $2, $3, 'aws', TRUE, $4, $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(config)
    .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn create_account(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    account_id: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount"
               ("_id", "version", "projectId", "name", "provider", "accountId", "cloudConnectionId")
           VALUES ($1, 1, $2, $3, 'aws', $3, $4)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(account_id)
    .bind(connection_id)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn create_ec2_resource(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    name: &str,
    arn: &str,
    tags: Value,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let slug = format!("res-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "CloudResource"
               ("_id", "version", "projectId", "name", "slug", "resourceIdentifier",
                "cloudProvider", "cloudResourceType", "providerResourceId",
                "cloudConnectionId", "cloudAccountId", "cloudRegion", "cloudTags",
                "cloudResourceKind", "isArchived")
           VALUES ($1, 1, $2, $3, $4, $4, 'aws', 'AWS::EC2::Instance', $5, $6, $7, 'us-east-1',
                   $8, 'resource', FALSE)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(&slug)
    .bind(arn)
    .bind(connection_id)
    .bind(AWS_ACCOUNT)
    .bind(tags)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn attach_label(
    pool: &PgPool,
    project_id: Uuid,
    cloud_resource_id: Uuid,
    label_name: &str,
) -> Result<(), AnyError> {
    let label_id = Uuid::new_v4();
    let slug = format!("lbl-{}", label_id.simple());
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, $3, $4, '#000000')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .bind(label_name)
    .bind(&slug)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(cloud_resource_id)
    .bind(label_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn create_recommendation(
    pool: &PgPool,
    project_id: Uuid,
    cloud_account_id: Uuid,
    cloud_resource_id: Option<Uuid>,
    rec_id: &str,
    kind: &str,
    action: &str,
    arn: &str,
    monthly_savings: f64,
    now: DateTime<Utc>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudCostRecommendation"
               ("_id", "version", "projectId", "cloudAccountId", "cloudResourceId", "provider",
                "recommendationId", "region", "resourceId", "resourceType", "resourceName",
                "kind", "action", "monthlySavings", "currency", "source", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, 'aws', $5, 'us-east-1', $6, 'EC2 instance', $5,
                   $7, $8, $9::float8::numeric, 'USD', 'AWS Cost Optimization Hub', $10)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(cloud_account_id)
    .bind(cloud_resource_id)
    .bind(rec_id)
    .bind(arn)
    .bind(kind)
    .bind(action)
    .bind(monthly_savings)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn create_rule(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    autonomy: &str,
    monthly_limit: Option<f64>,
    groups: Value,
    environments: Value,
    criteria: Option<Value>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule"
               ("_id", "version", "projectId", "name", "isEnabled", "triggerEntityType",
                "cloudSavingAutonomy", "cloudSavingMonthlyLimit", "cloudSavingActionGroups",
                "cloudSavingEnvironments", "cloudSavingProviders", "criteria")
           VALUES ($1, 1, $2, $3, TRUE, $4, $5, $6::float8::numeric, $7, $8, '[]'::jsonb, $9)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(TRIGGER_ENTITY_CLOUD_SAVING)
    .bind(autonomy)
    .bind(monthly_limit)
    .bind(groups)
    .bind(environments)
    .bind(criteria)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn load_actions(pool: &PgPool, project_id: Uuid) -> Result<Vec<Value>, AnyError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "recommendationId", "status", "origin", "environment", "kind",
                  "resourceId", "summary", "nextStepAt", "expiredAt",
                  "autoRemediationRuleId", "autoRemediationRuleName"
           FROM "CloudSavingsAction"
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
            "recommendationId": row.try_get::<Option<String>, _>("recommendationId")?,
            "status": row.try_get::<String, _>("status")?,
            "origin": row.try_get::<String, _>("origin")?,
            "environment": row.try_get::<String, _>("environment")?,
            "kind": row.try_get::<String, _>("kind")?,
            "resourceId": row.try_get::<String, _>("resourceId")?,
            "summary": row.try_get::<Option<String>, _>("summary")?,
            "nextStepAt": row.try_get::<Option<DateTime<Utc>>, _>("nextStepAt")?.map(iso),
            "expiredAt": row.try_get::<Option<DateTime<Utc>>, _>("expiredAt")?.map(iso),
            "autoRemediationRuleId": row.try_get::<Option<Uuid>, _>("autoRemediationRuleId")?.map(|id| id.to_string()),
            "autoRemediationRuleName": row.try_get::<Option<String>, _>("autoRemediationRuleName")?,
        }));
    }
    Ok(out)
}

fn find_action<'a>(actions: &'a [Value], rec_id: &str) -> Option<&'a Value> {
    actions.iter().find(|row| row["recommendationId"] == rec_id)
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
async fn connection_read_proposes_acts_without_asking_and_expires_gone_savings() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["CloudCostV1"]).await?);
    let fake = Arc::new(FakeAws::default());
    let (base_url, server) = start_fake_aws(Arc::clone(&fake)).await?;

    let now = Utc::now();
    let project_id = create_project(&pool, true).await?;
    let conn_id = create_connection(
        &pool,
        project_id,
        json!({
            "authMethod": "aws-access-key",
            "accessKeyId": "AKIATEST000000000001",
            "savingsActions": "clean-up"
        }),
        json!({"secretAccessKey": "test-secret"}),
    )
    .await?;
    let account_id = create_account(&pool, project_id, conn_id, AWS_ACCOUNT).await?;

    // Skip `run_costs` so only `run_savings` executes.
    sqlx::query(r#"UPDATE "CloudConnection" SET "pullState" = $2 WHERE "_id" = $1"#)
        .bind(conn_id)
        .bind(json!({"costsReadAt": iso(now), "costsVersion": 4}))
        .execute(&pool)
        .await?;

    let arn_dev = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000001001";
    let arn_prod = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000001002";
    let arn_label = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000001003";
    let arn_resize = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000001004";

    create_ec2_resource(
        &pool,
        project_id,
        conn_id,
        "dev-vm",
        arn_dev,
        json!({"environment": "dev"}),
    )
    .await?;
    let prod_res = create_ec2_resource(
        &pool,
        project_id,
        conn_id,
        "prod-vm",
        arn_prod,
        json!({"environment": "production"}),
    )
    .await?;
    let label_res =
        create_ec2_resource(&pool, project_id, conn_id, "label-vm", arn_label, json!({})).await?;
    attach_label(&pool, project_id, label_res, "dev").await?;
    create_ec2_resource(
        &pool,
        project_id,
        conn_id,
        "resize-vm",
        arn_resize,
        json!({"environment": "dev"}),
    )
    .await?;

    // Pre-existing `Proposed` action whose recommendation is no longer made -> must expire.
    let gone_action_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudSavingsAction"
               ("_id", "version", "createdAt", "updatedAt", "projectId", "cloudAccountId",
                "recommendationId", "provider", "kind", "status", "origin", "environment",
                "resourceId", "resourceName", "undo", "finalSnapshot", "monthlySavings", "currency")
           VALUES ($1, 1, $2, $2, $3, $4, 'rec-gone', 'aws', 'StopInstance', 'Proposed', 'Rule',
                   'NonProduction', $5, 'gone-vm', 'Undoable', FALSE, 25, 'USD')"#,
    )
    .bind(gone_action_id)
    .bind(now - Duration::hours(12))
    .bind(project_id)
    .bind(account_id)
    .bind("arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000009999")
    .execute(&pool)
    .await?;

    // Enabled AI rule using versioned `criteria` matching `Stop` actions up to $100/mo.
    let rule_id = create_rule(
        &pool,
        project_id,
        "Stop idle dev",
        "WithoutAsking",
        Some(100.0),
        json!(["Resize"]), // legacy column ignored because `criteria` is present!
        json!([]),
        Some(json!({
            "schemaVersion": 1,
            "filterCondition": "All",
            "filters": [
                { "field": "cloudSavingActionGroups", "operator": "HasAnyOf", "value": ["Stop"] }
            ]
        })),
    )
    .await?;

    *fake.recommendations.lock() = vec![
        hub_item("rec-dev", "Stop", 40.0, arn_dev, "m5.large", ""),
        hub_item("rec-prod", "Stop", 40.0, arn_prod, "m5.large", ""),
        hub_item("rec-label", "Stop", 40.0, arn_label, "m5.large", ""),
        hub_item(
            "rec-resize",
            "Rightsize",
            40.0,
            arn_resize,
            "m5.2xlarge",
            "m5.xlarge",
        ),
    ];

    let reading = build_reading(pool.clone(), clickhouse.clone(), base_url)?;
    let ran = read_single_cloud_connection(&pool, conn_id, SECRET, Some(&reading), now).await?;
    assert!(ran);

    let actions = load_actions(&pool, project_id).await?;
    assert_eq!(actions.len(), 4, "actions: {actions:#?}");

    // 1. Gone proposal expired.
    let gone = find_action(&actions, "rec-gone").ok_or("missing rec-gone")?;
    assert_eq!(gone["status"], "Expired");
    assert_eq!(
        gone["summary"],
        "No longer needed: the recommender no longer makes this saving."
    );
    assert!(gone["expiredAt"].is_string());

    // 2. Tag-confirmed non-prod EC2 queued as `Applying` without asking.
    let dev = find_action(&actions, "rec-dev").ok_or("missing rec-dev")?;
    assert_eq!(dev["status"], "Applying");
    assert_eq!(dev["origin"], "Rule");
    assert_eq!(dev["environment"], "NonProduction");
    assert_eq!(dev["autoRemediationRuleId"], rule_id.to_string());
    assert_eq!(dev["autoRemediationRuleName"], "Stop idle dev");
    assert_eq!(dev["nextStepAt"], json!(iso(now)));

    // 3. Production EC2 proposed (never made without asking) + feed entry written.
    let prod = find_action(&actions, "rec-prod").ok_or("missing rec-prod")?;
    assert_eq!(prod["status"], "Proposed");
    assert_eq!(prod["origin"], "Rule");
    assert_eq!(prod["environment"], "Production");
    assert_eq!(prod["summary"], SavingsAiReason::Production.sentence());

    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "CloudResourceFeed"
           WHERE "projectId" = $1 AND "cloudResourceId" = $2
             AND "cloudResourceFeedEventType" = 'SavingsActionProposed'"#,
    )
    .bind(project_id)
    .bind(prod_res)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        feed_count, 1,
        "proposal must write SavingsActionProposed feed"
    );

    // 4. Label-only non-prod EC2 proposed (never made without asking, #11347).
    let label = find_action(&actions, "rec-label").ok_or("missing rec-label")?;
    assert_eq!(label["status"], "Proposed");
    assert_eq!(label["environment"], "NonProduction");
    assert_eq!(
        label["summary"],
        SavingsAiReason::OnlyLabelsSayNonProduction.sentence()
    );

    // 5. Resize recommendation skipped because connection only grants `clean-up`.
    assert!(find_action(&actions, "rec-resize").is_none());

    // 6. Repeat pass is completely idempotent.
    let repeat =
        evaluate_accounts(&pool, project_id, &[account_id], now + Duration::minutes(5)).await;
    assert_eq!(repeat, SavingsAiOutcome::default());

    server.abort();
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 2: `Project.enableAi = false` still expires gone proposals, creates nothing
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn enable_ai_off_still_expires_gone_proposals_without_creating_new_ones() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let now = Utc::now();
    let project_id = create_project(&pool, false).await?;
    let conn_id = create_connection(
        &pool,
        project_id,
        json!({"savingsActions": "resize"}),
        json!({}),
    )
    .await?;
    let account_id = create_account(&pool, project_id, conn_id, AWS_ACCOUNT).await?;
    let arn = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000002001";
    let res = create_ec2_resource(
        &pool,
        project_id,
        conn_id,
        "dev-vm",
        arn,
        json!({"environment": "dev"}),
    )
    .await?;
    create_recommendation(
        &pool,
        project_id,
        account_id,
        Some(res),
        "rec-active",
        "idle",
        "Stop",
        arn,
        40.0,
        now,
    )
    .await?;
    create_rule(
        &pool,
        project_id,
        "Stop dev",
        "WithoutAsking",
        Some(500.0),
        json!([]),
        json!([]),
        None,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudSavingsAction"
               ("_id", "version", "createdAt", "updatedAt", "projectId", "cloudAccountId",
                "recommendationId", "provider", "kind", "status", "origin", "environment",
                "resourceId", "resourceName", "undo", "finalSnapshot", "monthlySavings", "currency")
           VALUES ($1, 1, $2, $2, $3, $4, 'rec-vanished', 'aws', 'StopInstance', 'Proposed',
                   'Person', 'NonProduction', $5, 'old-vm', 'Undoable', FALSE, 20, 'USD')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - Duration::hours(6))
    .bind(project_id)
    .bind(account_id)
    .bind("arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000002999")
    .execute(&pool)
    .await?;

    let outcome = evaluate_accounts(&pool, project_id, &[account_id], now).await;
    assert_eq!(
        outcome,
        SavingsAiOutcome {
            proposed: 0,
            made_without_asking: 0,
            expired: 1,
        }
    );
    let actions = load_actions(&pool, project_id).await?;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["recommendationId"], "rec-vanished");
    assert_eq!(actions[0]["status"], "Expired");
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 3: Defaults, Off beating WithoutAsking, OverLimit, CircuitBreaker, 30-day quiet window
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn defaults_limits_off_rule_circuit_breaker_and_quiet_period() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let now = Utc::now();

    // --- 3a: No rules -> Defaults propose without acting ---
    let proj_defaults = create_project(&pool, true).await?;
    let conn_d = create_connection(
        &pool,
        proj_defaults,
        json!({"savingsActions": "clean-up"}),
        json!({}),
    )
    .await?;
    let acct_d = create_account(&pool, proj_defaults, conn_d, AWS_ACCOUNT).await?;
    let arn_d = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000003001";
    let res_d = create_ec2_resource(
        &pool,
        proj_defaults,
        conn_d,
        "dev-d",
        arn_d,
        json!({"environment": "dev"}),
    )
    .await?;
    create_recommendation(
        &pool,
        proj_defaults,
        acct_d,
        Some(res_d),
        "rec-d",
        "idle",
        "Stop",
        arn_d,
        40.0,
        now,
    )
    .await?;

    let out_d = evaluate_accounts(&pool, proj_defaults, &[acct_d], now).await;
    assert_eq!(
        out_d,
        SavingsAiOutcome {
            proposed: 1,
            made_without_asking: 0,
            expired: 0,
        }
    );
    let actions_d = load_actions(&pool, proj_defaults).await?;
    assert_eq!(actions_d[0]["status"], "Proposed");
    assert_eq!(
        actions_d[0]["summary"],
        SavingsAiReason::Defaults.sentence()
    );

    // Dismiss it and verify 30-day quiet window: day +10 is quiet, day +31 proposes again!
    sqlx::query(
        r#"UPDATE "CloudSavingsAction"
           SET "status" = 'Dismissed', "dismissedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(
        actions_d[0]["id"].as_str().unwrap_or_default(),
    )?)
    .bind(now)
    .execute(&pool)
    .await?;

    let quiet = evaluate_accounts(&pool, proj_defaults, &[acct_d], now + Duration::days(10)).await;
    assert_eq!(quiet.proposed, 0, "dismissed 10d ago must stay quiet");

    let after_quiet =
        evaluate_accounts(&pool, proj_defaults, &[acct_d], now + Duration::days(31)).await;
    assert_eq!(
        after_quiet.proposed, 1,
        "dismissed 31d ago may be proposed again"
    );

    // --- 3b: Off beats WithoutAsking, OverLimit proposes, CircuitBreaker trips at 10/hr ---
    let proj_rules = create_project(&pool, true).await?;
    let conn_r = create_connection(
        &pool,
        proj_rules,
        json!({"savingsActions": "clean-up"}),
        json!({}),
    )
    .await?;
    let acct_r = create_account(&pool, proj_rules, conn_r, AWS_ACCOUNT).await?;
    let arn_over = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000003002";
    let res_over = create_ec2_resource(
        &pool,
        proj_rules,
        conn_r,
        "dev-over",
        arn_over,
        json!({"environment": "dev"}),
    )
    .await?;
    create_recommendation(
        &pool,
        proj_rules,
        acct_r,
        Some(res_over),
        "rec-over",
        "idle",
        "Stop",
        arn_over,
        400.0,
        now,
    )
    .await?;

    create_rule(
        &pool,
        proj_rules,
        "Act",
        "WithoutAsking",
        Some(100.0),
        json!([]),
        json!([]),
        None,
    )
    .await?;
    let off_rule = create_rule(
        &pool,
        proj_rules,
        "Never dev",
        "Off",
        None,
        json!([]),
        json!(["NonProduction"]),
        None,
    )
    .await?;

    // Off rule beats WithoutAsking -> nothing created!
    let blocked = evaluate_accounts(&pool, proj_rules, &[acct_r], now).await;
    assert_eq!(blocked, SavingsAiOutcome::default());

    // Disable Off rule -> now $400 exceeds $100 limit -> proposed with OverLimit!
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(off_rule)
        .execute(&pool)
        .await?;
    let over = evaluate_accounts(&pool, proj_rules, &[acct_r], now).await;
    assert_eq!(over.proposed, 1);
    assert_eq!(over.made_without_asking, 0);
    let actions_r = load_actions(&pool, proj_rules).await?;
    assert_eq!(
        actions_r[0]["summary"],
        SavingsAiReason::OverLimit.sentence()
    );

    // Seed 10 unattended changes in the last hour -> 11th ($40 <= $100) trips CircuitBreaker!
    for i in 0..10 {
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction"
                   ("_id", "version", "createdAt", "updatedAt", "projectId", "cloudAccountId",
                    "recommendationId", "provider", "kind", "status", "origin", "environment",
                    "resourceId", "resourceName", "undo", "finalSnapshot", "monthlySavings", "currency")
               VALUES ($1, 1, $2, $2, $3, $4, $5, 'aws', 'StopInstance', 'AppliedWithoutAsking',
                       'Rule', 'NonProduction', $5, $5, 'Undoable', FALSE, 10, 'USD')"#,
        )
        .bind(Uuid::new_v4())
        .bind(now - Duration::minutes(10))
        .bind(proj_rules)
        .bind(acct_r)
        .bind(format!("earlier-{i}"))
        .execute(&pool)
        .await?;
    }
    assert_eq!(
        count_changes_without_asking_this_hour(&pool, proj_rules, now).await?,
        10
    );

    let arn_small = "arn:aws:ec2:us-east-1:123456789012:instance/i-0000000000003003";
    let res_small = create_ec2_resource(
        &pool,
        proj_rules,
        conn_r,
        "dev-small",
        arn_small,
        json!({"environment": "dev"}),
    )
    .await?;
    create_recommendation(
        &pool,
        proj_rules,
        acct_r,
        Some(res_small),
        "rec-small",
        "idle",
        "Stop",
        arn_small,
        40.0,
        now,
    )
    .await?;

    let tripped = evaluate_accounts(&pool, proj_rules, &[acct_r], now).await;
    assert_eq!(tripped.made_without_asking, 0);
    assert_eq!(tripped.proposed, 1);
    let actions_after = load_actions(&pool, proj_rules).await?;
    let small = find_action(&actions_after, "rec-small").ok_or("missing rec-small")?;
    assert_eq!(small["status"], "Proposed");
    assert_eq!(small["summary"], SavingsAiReason::CircuitBreaker.sentence());

    Ok(())
}
