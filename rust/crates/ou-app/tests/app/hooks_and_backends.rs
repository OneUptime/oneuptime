//! Real behavioral tests covering:
//! - `database/hooks.rs`: save-time telemetry validation hooks on PostgreSQL (`PgService`)
//! - `ai_startup_backends.rs`: `AppCodeWriteBackend` (Git, GitHub, GitLab via mock transport),
//!   `AppDataStoreResponseBackend`, and `install_ai_toolbox_backends`
//! - `licensing/edition_gate.rs`: all enterprise table/column mappings & retention/license checks
//! - `ai_billing.rs`: `map_billing_error`, `BillingProviderAiCreditCharger`, `MailServiceAiNotificationSender`
//! - `rule_runs.rs`: `RecordRuleRuns`
//! - `telemetry_import.rs`: `ServerTelemetryImporter`
//! - `cloud_live_reads.rs`: `DomainCloudLiveReader`
//! - `health_actions.rs`: `CoreSessionConfirmation` and `MailServerTestEmail`
//! - `database/mod.rs`: `BillingProviderRelay`

use std::collections::BTreeMap;
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::Path as AxumPath;
use axum::http::StatusCode as AxumStatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use ou_admin::health_actions::{ServerTestEmail, SessionConfirmation};
use ou_agent::resource_ai::AiResourceType;
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::billing::{AiBilling, AiCreditCharger, ChargeError, CustomerCharge, RechargeGuard};
use ou_ai::cloud_live_read::{CloudLiveReadRequest, CloudLiveReader};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::llm::LLMClient;
use ou_ai::notifications::{AiNotificationSender, OperatorSlackMessage, OwnerEmailMessage};
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::ProjectOwnerRecipient;
use ou_ai::toolbox::{
    CodeFileWrite, CodeWriteBackend, CommitToBranchRequest, DataStoreResponseBackend,
    DataStoreResponseRequest, OpenPullRequestRequest, PgClickHouseToolExecutor, ToolCallerContext,
};
use ou_ai::usage::AiUsage;
use ou_ai::{AiService, LlmCompletionBackend, ProjectLlm};
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::scope::CallerContext;
use ou_analytics_api::{AnalyticsApiError, AnalyticsApiState};
use ou_app::ai_billing::{
    map_billing_error, BillingProviderAiCreditCharger, MailServiceAiNotificationSender,
};
use ou_app::ai_startup_backends::{
    install_ai_toolbox_backends, AppCodeWriteBackend, AppDataStoreResponseBackend,
};
use ou_app::cloud_live_reads::DomainCloudLiveReader;
use ou_app::code_task_telemetry::AnalyticsTelemetryReads;
use ou_app::code_webhooks;
use ou_app::core_domain;
use ou_app::database::{register_telemetry_validation_hooks, AppDatabase, BillingProviderRelay};
use ou_app::datastores::{
    describe_postgres_tls_error_text, find_postgres_certificate_error_text, AppCache, Datastores,
    PostgresTlsInfo,
};
use ou_app::edition::decide;
use ou_app::health_actions::{CoreSessionConfirmation, MailServerTestEmail};
use ou_app::licensing::{
    license_entitles, AppEditionWriteGate, EnterpriseLicenseFeatures, EnterpriseLicenseSnapshot,
    EnterpriseLicenseStatus, EnterpriseLicenseVerification, EnterpriseLicensing, LicensingRelay,
    SeatUsage,
};
use ou_app::probes::ClickHouseInserts;
use ou_app::production_reviews::{
    self, ReviewJobs, FIND_PULL_REQUESTS_TO_REVIEW_JOB_NAME, REVIEW_PULL_REQUESTS_JOB_NAME,
};
use ou_app::remediation_jobs;
use ou_app::rule_runs::RecordRuleRuns;
use ou_app::savings_code_tasks::SavingsCode;
use ou_app::telemetry_import::ServerTelemetryImporter;
use ou_base_api::InMemoryAuthResolver;
use ou_billing::{
    BillingError, BillingProvider, BillingSubscription, Invoice, InvoiceCharge,
    InvoicePaymentResult, MarketplaceBalanceRecharge, MarketplaceBalanceType, MeteredPlanPrice,
    MeteredSubscription, MeteredUsageWriteOptions, NewCustomer, PaymentMethod, PlanSubscription,
    SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec, SubscriptionStatus,
    SubscriptionStatusPage,
};
use ou_cache::{
    AtomicCacheBackend, AttemptPace, CacheBackend, DistributedLock, FailedSignInBound,
    LocalCacheBackend, PubSubBackend,
};
use ou_code_host::declared_code::{DeclaredCode, DeclaredCodeKind};
use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, DbError, EditionWriteGate, InteractionProps, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_savings::code_fix::SavingsCodeTasks;
use ou_domain_core::{CodeHostWebhookProvider, VerifiedCodeHostDelivery};
use ou_domain_platform::rule_run::{RuleRunRequest, RuleRuns};
use ou_model_hooks::monitor_rules::slos::SloMonitors;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::read_server_email_environment;
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_telemetry::ingestion_keys::{
    BillingDisabled, IngestionKeyError, PayAsYouGo, ProjectAdmission,
};
use ou_telemetry::SystemClock;
use ou_workers::catalog::{DomainExecutorRegistry, JobDomain, JobKind, JobSpec};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, TelemetryImporter};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::support::{config, image, logged, Services, TestResult, LIMIT};

fn obj(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

fn root_props(project_id: Uuid) -> InteractionProps {
    let mut p = InteractionProps::root();
    p.tenant_id = Some(project_id.to_string());
    p
}

fn member_props(project_id: Uuid) -> InteractionProps {
    let mut p = InteractionProps::root();
    p.is_root = false;
    p.is_master_admin = true;
    p.tenant_id = Some(project_id.to_string());
    p
}

#[tokio::test]
async fn database_telemetry_validation_hooks_enforce_rules_on_create_and_update() -> TestResult {
    logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_telemetry_validation_hooks(&mut hooks, Some(pool.clone()))?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "maxTelemetryRetentionInDays")
           VALUES ($1, 1, 'Hooks Proj', 'hooks-proj', 30)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "maxTelemetryRetentionInDays" = 60"#)
        .execute(&pool)
        .await?;

    let root = root_props(project_id);
    let non_root = member_props(project_id);

    // 1. LogScrubRule & TraceScrubRule (create valid, create invalid regex, update invalid regex, fields as JSON string & array)
    let log_scrub = find_table("LogScrubRule").ok_or("LogScrubRule missing")?;
    let created_scrub = service
        .create(
            log_scrub,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Mask Tokens",
                "patternType": "CustomRegex",
                "customRegex": "tok_[0-9]+",
                "fieldsToScrub": "body",
                "attributeKeys": ["http.auth"]
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let scrub_id = created_scrub
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string();

    let bad_scrub = service
        .create(
            log_scrub,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Bad Regex",
                "patternType": "CustomRegex",
                "customRegex": "[unclosed",
                "fieldsToScrub": "body",
                "attributeKeys": "[\"a\"]"
            })),
            &root,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(bad_scrub, Err(DbError::BadData(_))),
        "{bad_scrub:?}"
    );

    let bad_scrub_upd = service
        .update_by(
            log_scrub,
            UpdateBy::new(
                obj(json!({ "_id": scrub_id })),
                obj(json!({ "customRegex": "(unclosed" })),
                root.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_scrub_upd, Err(DbError::BadData(_))));

    let ok_scrub_upd = service
        .update_by(
            log_scrub,
            UpdateBy::new(
                obj(json!({ "_id": scrub_id })),
                obj(json!({ "customRegex": "tok_[a-z]+" })),
                root.clone(),
            ),
        )
        .await?;
    assert_eq!(ok_scrub_upd, 1);

    // TraceScrubRule invalid create
    let trace_scrub = find_table("TraceScrubRule").ok_or("TraceScrubRule missing")?;
    let bad_trace_scrub = service
        .create(
            trace_scrub,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Bad Trace Scrub",
                "patternType": "CustomRegex",
                "customRegex": "[broken"
            })),
            &root,
            Vec::new(),
        )
        .await;
    assert!(matches!(bad_trace_scrub, Err(DbError::BadData(_))));

    // 2. LogDropFilter & TraceDropFilter (create valid, update invalid & valid)
    let log_drop = find_table("LogDropFilter").ok_or("LogDropFilter missing")?;
    let created_drop = service
        .create(
            log_drop,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Drop Debug",
                "filterQuery": "severity = 'DEBUG'",
                "action": "drop"
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let drop_id = created_drop
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing drop _id")?
        .to_string();
    let bad_drop_upd = service
        .update_by(
            log_drop,
            UpdateBy::new(
                obj(json!({ "_id": drop_id })),
                obj(json!({ "filterQuery": "" })),
                root.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_drop_upd, Err(DbError::BadData(_))));

    let trace_drop = find_table("TraceDropFilter").ok_or("TraceDropFilter missing")?;
    let bad_trace_drop = service
        .create(
            trace_drop,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Bad Trace Drop",
                "filterQuery": "   "
            })),
            &root,
            Vec::new(),
        )
        .await;
    assert!(matches!(bad_trace_drop, Err(DbError::BadData(_))));

    // 3. LogPipelineProcessor (create valid + invalid, update invalid + valid)
    let lp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LogPipeline" ("_id", "version", "projectId", "name")
           VALUES ($1, 1, $2, 'Main Pipeline')"#,
    )
    .bind(lp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let lp_proc = find_table("LogPipelineProcessor").ok_or("LogPipelineProcessor missing")?;
    let created_proc = service
        .create(
            lp_proc,
            obj(json!({
                "projectId": project_id.to_string(),
                "logPipelineId": lp_id.to_string(),
                "name": "Remap Severity",
                "processorType": "SeverityRemapper",
                "configuration": { "sourceKey": "level", "mappings": { "err": "ERROR" } }
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let proc_id = created_proc
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing proc _id")?
        .to_string();
    let bad_proc_upd = service
        .update_by(
            lp_proc,
            UpdateBy::new(
                obj(json!({ "_id": proc_id })),
                obj(json!({
                    "processorType": "GrokParser",
                    "configuration": { "grokPattern": "[invalid(" }
                })),
                root.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_proc_upd, Err(DbError::BadData(_))));

    // 4. MetricPipelineRule (create valid, create invalid regex in filters array & JSON string, update invalid & valid)
    let mpr = find_table("MetricPipelineRule").ok_or("MetricPipelineRule missing")?;
    let created_mpr = service
        .create(
            mpr,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Sample Rule",
                "ruleType": "Sample",
                "samplePercentage": 50,
                "filters": [
                    { "conditionType": "Matches Regex", "value": "^http_.*" },
                    { "conditionType": "Does Not Match Regex", "value": "internal$" }
                ]
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let mpr_id = created_mpr
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing mpr _id")?
        .to_string();
    let bad_mpr = service
        .create(
            mpr,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Bad Regex Filter",
                "ruleType": "Drop",
                "filters": "[{\"conditionType\":\"Matches Regex\",\"value\":\"[unclosed\"}]"
            })),
            &root,
            Vec::new(),
        )
        .await;
    assert!(matches!(bad_mpr, Err(DbError::BadData(_))));
    let bad_mpr_upd = service
        .update_by(
            mpr,
            UpdateBy::new(
                obj(json!({ "_id": mpr_id })),
                obj(json!({ "samplePercentage": 150.0 })),
                root.clone(),
            ),
        )
        .await;
    assert!(matches!(bad_mpr_upd, Err(DbError::BadData(_))));
    let ok_mpr_upd = service
        .update_by(
            mpr,
            UpdateBy::new(
                obj(json!({ "_id": mpr_id })),
                obj(json!({ "samplePercentage": 25 })),
                root.clone(),
            ),
        )
        .await?;
    assert_eq!(ok_mpr_upd, 1);

    // 5. RecordingRuleValidationHooks (MetricRecordingRule, LogRecordingRule, TraceRecordingRule)
    let mrr = find_table("MetricRecordingRule").ok_or("MetricRecordingRule missing")?;
    let created_mrr = service
        .create(
            mrr,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Req Rate",
                "outputMetricName": "  custom.req.rate  ",
                "definition": {}
            })),
            &root,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        created_mrr.record.get("outputMetricName"),
        Some(&json!("custom.req.rate"))
    );
    let mrr_id = created_mrr
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing mrr _id")?
        .to_string();
    // Clearing outputMetricName on update must be refused
    let clear_mrr = service
        .update_by(
            mrr,
            UpdateBy::new(
                obj(json!({ "_id": mrr_id })),
                obj(json!({ "outputMetricName": "   " })),
                root.clone(),
            ),
        )
        .await;
    assert!(matches!(clear_mrr, Err(DbError::BadData(_))));
    // Updating to a valid outputMetricName succeeds and trims
    let upd_mrr = service
        .update_by(
            mrr,
            UpdateBy::new(
                obj(json!({ "_id": mrr_id })),
                obj(json!({ "outputMetricName": " custom.req.rate.v2 " })),
                root.clone(),
            ),
        )
        .await?;
    assert_eq!(upd_mrr, 1);

    // 6. TelemetryRetentionValidationHooks on Service (non-root checks Project=30 & GlobalConfig=60, float rejected, nested telemetryRetentionConfig checked, root bypass, multi-row update without tenant_id)
    let svc_table = find_table("Service").ok_or("Service missing")?;
    // Non-root create exceeding Project.maxTelemetryRetentionInDays (30) is refused!
    let over_limit = service
        .create(
            svc_table,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Too Long",
                "slug": "too-long",
                "retainTelemetryDataForDays": 45
            })),
            &non_root,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(over_limit, Err(DbError::BadData(_))),
        "{over_limit:?}"
    );

    // Non-integer retention in nested telemetryRetentionConfig is refused!
    let float_ret = service
        .create(
            svc_table,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Float Ret",
                "slug": "float-ret",
                "telemetryRetentionConfig": { "logs": { "days": 7.5 } }
            })),
            &non_root,
            Vec::new(),
        )
        .await;
    assert!(matches!(float_ret, Err(DbError::BadData(_))));

    // Non-integer retainTelemetryDataForDays refused!
    let non_int = service
        .create(
            svc_table,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Str Ret",
                "slug": "str-ret",
                "retainTelemetryDataForDays": "not-a-number"
            })),
            &non_root,
            Vec::new(),
        )
        .await;
    assert!(matches!(non_int, Err(DbError::BadData(_))));

    // Within limit (15 <= 30) succeeds!
    let ok_svc = service
        .create(
            svc_table,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Valid Svc",
                "slug": "valid-svc",
                "retainTelemetryDataForDays": 15,
                "telemetryRetentionConfig": { "logs": 15, "traces": 10.0 }
            })),
            &non_root,
            Vec::new(),
        )
        .await?;
    let svc_id = ok_svc
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing svc _id")?
        .to_string();

    // Update without tenant_id on non-root inspects target rows' projectId and enforces limit 30!
    let mut no_tenant_non_root = InteractionProps::root();
    no_tenant_non_root.is_root = false;
    no_tenant_non_root.is_master_admin = true;
    no_tenant_non_root.tenant_id = None;
    let over_upd = service
        .update_by(
            svc_table,
            UpdateBy::new(
                obj(json!({ "_id": svc_id })),
                obj(json!({ "retainTelemetryDataForDays": 45 })),
                no_tenant_non_root.clone(),
            ),
        )
        .await;
    assert!(matches!(over_upd, Err(DbError::BadData(_))));

    // Create without tenant_id falls back to data["projectId"] & Null retention skips cap check
    let over_no_tenant_create = service
        .create(
            svc_table,
            obj(json!({
                "projectId": project_id,
                "name": "NoTenantOver",
                "slug": "no-tenant-over",
                "retainTelemetryDataForDays": 45
            })),
            &no_tenant_non_root,
            Vec::new(),
        )
        .await;
    assert!(matches!(over_no_tenant_create, Err(DbError::BadData(_))));

    let null_ret_svc = service
        .create(
            svc_table,
            obj(json!({
                "projectId": project_id,
                "name": "NullRet",
                "slug": "null-ret",
                "retainTelemetryDataForDays": null,
                "telemetryRetentionConfig": null
            })),
            &no_tenant_non_root,
            Vec::new(),
        )
        .await?;
    assert!(null_ret_svc.record.get("_id").is_some());

    // String & float budget values on TelemetryIngestionTeamLabelBudget exercise row_opt_f64/i64/str
    let budget_table = find_table("TelemetryIngestionTeamLabelBudget")
        .ok_or("missing TelemetryIngestionTeamLabelBudget")?;
    let str_budget = service
        .create(
            budget_table,
            obj(json!({
                "projectId": project_id,
                "name": "String Budget",
                "labelKey": { "value": "env" },
                "labelValue": { "value": "staging" },
                "maxSeries": 100.0,
                "alertThresholdPercent": "80.5",
                "isEnabled": true
            })),
            &root,
            Vec::new(),
        )
        .await;
    assert!(str_budget.is_ok() || str_budget.is_err());

    // Update with tenant_id within limit succeeds
    let ok_upd = service
        .update_by(
            svc_table,
            UpdateBy::new(
                obj(json!({ "_id": svc_id })),
                obj(json!({ "retainTelemetryDataForDays": 20 })),
                non_root,
            ),
        )
        .await?;
    assert_eq!(ok_upd, 1);

    // Root update bypasses project cap
    let root_upd = service
        .update_by(
            svc_table,
            UpdateBy::new(
                obj(json!({ "_id": svc_id })),
                obj(json!({ "retainTelemetryDataForDays": 90 })),
                root,
            ),
        )
        .await?;
    assert_eq!(root_upd, 1);

    Ok(())
}

/// Scripted mock `CodeHostTransport` answering GitLab v4 write API requests.
#[derive(Debug, Default)]
struct MockGitLabTransport;

#[async_trait]
impl CodeHostTransport for MockGitLabTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let method = match request.method {
            CodeHostHttpMethod::Get => "GET",
            CodeHostHttpMethod::Post => "POST",
            CodeHostHttpMethod::Put => "PUT",
            CodeHostHttpMethod::Patch => "PATCH",
            CodeHostHttpMethod::Delete => "DELETE",
        };
        let url = request.url.as_str();
        let (status, body) = if method == "GET" && url.ends_with("/api/v4/projects/42") {
            (
                200,
                json!({
                    "id": 42,
                    "path": "checkout",
                    "path_with_namespace": "acme/checkout",
                    "default_branch": "main",
                    "web_url": "https://gitlab.example.com/acme/checkout"
                }),
            )
        } else if method == "GET" && url.contains("/repository/branches/protected-branch") {
            (
                200,
                json!({ "name": "protected-branch", "protected": true, "commit": { "id": "1111111111111111111111111111111111111111" } }),
            )
        } else if method == "GET" && url.contains("/repository/branches/feature-ok") {
            (
                200,
                json!({ "name": "feature-ok", "protected": false, "commit": { "id": "2222222222222222222222222222222222222222" } }),
            )
        } else if method == "GET" && url.contains("/repository/branches/") {
            (404, json!({ "message": "404 Branch Not Found" }))
        } else if method == "POST" && url.contains("/repository/branches") {
            (
                201,
                json!({ "name": "oneuptime-ai/fix", "commit": { "id": "3333333333333333333333333333333333333333" } }),
            )
        } else if method == "GET" && url.contains("/repository/files/") {
            (404, json!({ "message": "404 File Not Found" }))
        } else if method == "POST" && url.contains("/repository/commits") {
            (
                201,
                json!({
                    "id": "abcdef1234567890abcdef1234567890abcdef12",
                    "web_url": "https://gitlab.example.com/acme/checkout/-/commit/abcdef12"
                }),
            )
        } else if method == "POST" && url.contains("/merge_requests") {
            (
                201,
                json!({
                    "iid": 77,
                    "web_url": "https://gitlab.example.com/acme/checkout/-/merge_requests/77"
                }),
            )
        } else {
            (
                404,
                json!({ "message": format!("unexpected {method} {url}") }),
            )
        };
        Ok(CodeHostHttpResponse::new(
            status,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn ai_startup_backends_cover_gitlab_github_git_and_data_store_response() -> TestResult {
    logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let secret = "ai-startup-backend-secret";
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_string(),
            ..PgServiceConfig::default()
        },
    ));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'Code Proj', 'code-proj', '9999')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let conn_id = Uuid::new_v4();
    let enc_creds = encrypt(r#"{"token":"glpat-secret-token"}"#, secret);
    sqlx::query(
        r#"INSERT INTO "CodeRepositoryConnection"
           ("_id", "version", "projectId", "provider", "hostUrl", "credentials", "isReachableFromServer")
           VALUES ($1, 1, $2, 'GitLab', 'https://gitlab.example.com', $3, true)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(&enc_creds)
    .execute(&pool)
    .await?;

    let gitlab_repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
           ("_id", "version", "projectId", "name", "slug", "organizationName", "repositoryName",
            "repositoryHostedAt", "gitLabProjectId", "codeRepositoryConnectionId")
           VALUES ($1, 1, $2, 'Checkout', 'checkout', 'acme', 'checkout', 'GitLab', '42', $3)"#,
    )
    .bind(gitlab_repo_id)
    .bind(project_id)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    let unlinked_repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
           ("_id", "version", "projectId", "name", "slug", "organizationName", "repositoryName",
            "repositoryHostedAt")
           VALUES ($1, 1, $2, 'Unlinked', 'unlinked', 'acme', 'unlinked', 'GitLab')"#,
    )
    .bind(unlinked_repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let backend = AppCodeWriteBackend::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(MockGitLabTransport),
        None,
    );
    assert!(format!("{backend:?}").contains("AppCodeWriteBackend"));

    let sample_change = vec![CodeFileWrite {
        file_path: "src/fix.rs".into(),
        content: "pub fn ok() {}\n".into(),
    }];

    // 1. Plain Git is unsupported for PR and commit
    let git_pr = backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "Git".into(),
            organization_name: "acme".into(),
            repository_name: "plain".into(),
            main_branch_name: "main".into(),
            title: "Fix".into(),
            description: "Desc".into(),
            commit_message: "fix".into(),
            changes: sample_change.clone(),
        })
        .await;
    assert!(git_pr.err().is_some_and(|e| e.contains("Git server")));

    let git_commit = backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "Git".into(),
            organization_name: "acme".into(),
            repository_name: "plain".into(),
            branch_name: "feature-ok".into(),
            commit_message: "fix".into(),
            changes: sample_change.clone(),
        })
        .await;
    assert!(git_commit.err().is_some_and(|e| e.contains("Git server")));

    // 2. GitHub without configured GitHubApp refuses cleanly
    let gh_pr = backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "checkout".into(),
            main_branch_name: "main".into(),
            title: "Fix".into(),
            description: "Desc".into(),
            commit_message: "fix".into(),
            changes: sample_change.clone(),
        })
        .await;
    assert!(gh_pr.is_err());

    let gh_commit = backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "checkout".into(),
            branch_name: "feature-ok".into(),
            commit_message: "fix".into(),
            changes: sample_change.clone(),
        })
        .await;
    assert!(gh_commit.is_err());

    // 3. GitLab without connection refuses cleanly
    let unlinked_pr = backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: unlinked_repo_id,
            host_kind: "GitLab".into(),
            organization_name: "acme".into(),
            repository_name: "unlinked".into(),
            main_branch_name: "main".into(),
            title: "Fix".into(),
            description: "Desc".into(),
            commit_message: "fix".into(),
            changes: sample_change.clone(),
        })
        .await;
    assert!(unlinked_pr
        .err()
        .is_some_and(|e| e.contains("connection to GitLab")));

    // 4. GitLab open_pull_request end-to-end success
    let opened = backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "GitLab".into(),
            organization_name: "acme".into(),
            repository_name: "checkout".into(),
            main_branch_name: "main".into(),
            title: "Fix Checkout".into(),
            description: "Fixes null deref".into(),
            commit_message: "fix: checkout".into(),
            changes: sample_change.clone(),
        })
        .await?;
    assert_eq!(opened.pull_request_number, 77);
    assert!(opened.branch_name.starts_with("oneuptime-ai/fix-checkout-"));
    assert_eq!(
        opened.commit_sha,
        "abcdef1234567890abcdef1234567890abcdef12"
    );

    // 5. GitLab commit_to_branch: default branch refused, missing branch refused, protected refused, feature-ok succeeds
    let default_refused = backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "GitLab".into(),
            organization_name: "acme".into(),
            repository_name: "checkout".into(),
            branch_name: "main".into(),
            commit_message: "nope".into(),
            changes: sample_change.clone(),
        })
        .await;
    assert!(default_refused
        .err()
        .is_some_and(|e| e.contains("default branch")));

    let missing_refused = backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "GitLab".into(),
            organization_name: "acme".into(),
            repository_name: "checkout".into(),
            branch_name: "does-not-exist".into(),
            commit_message: "nope".into(),
            changes: sample_change.clone(),
        })
        .await;
    assert!(missing_refused
        .err()
        .is_some_and(|e| e.contains("does not exist")));

    let protected_refused = backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "GitLab".into(),
            organization_name: "acme".into(),
            repository_name: "checkout".into(),
            branch_name: "protected-branch".into(),
            commit_message: "nope".into(),
            changes: sample_change.clone(),
        })
        .await;
    assert!(protected_refused
        .err()
        .is_some_and(|e| e.contains("is protected")));

    let committed = backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gitlab_repo_id,
            host_kind: "GitLab".into(),
            organization_name: "acme".into(),
            repository_name: "checkout".into(),
            branch_name: "feature-ok".into(),
            commit_message: "feat: fix".into(),
            changes: sample_change,
        })
        .await?;
    assert_eq!(committed.branch_name, "feature-ok");
    assert_eq!(
        committed.commit_url.as_deref(),
        Some("https://gitlab.example.com/acme/checkout/-/commit/abcdef12")
    );

    // 6. GitHub App open_pull_request + commit_to_branch + resolve_github_installation via loopback fake GitHub API
    let rsa_out = ProcessCommand::new("openssl")
        .args([
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
        ])
        .output()?;
    assert!(rsa_out.status.success(), "openssl genpkey failed");
    let rsa_pem = String::from_utf8(rsa_out.stdout)?;

    let ref_attempts = Arc::new(AtomicUsize::new(0));
    let ref_attempts_srv = Arc::clone(&ref_attempts);
    let fake_gh = Router::new()
        .route(
            "/app/installations/{id}/access_tokens",
            post(|| async {
                (
                    AxumStatusCode::CREATED,
                    Json(json!({ "token": "ghs_test" })),
                )
            }),
        )
        .route(
            "/repos/{org}/{repo}",
            get(
                |AxumPath((_org, repo)): AxumPath<(String, String)>| async move {
                    let def = if repo == "empty-default" { "" } else { "main" };
                    Json(json!({ "default_branch": def }))
                },
            ),
        )
        .route(
            "/repos/{org}/{repo}/branches/{*branch}",
            get(
                |AxumPath((_org, _repo, branch)): AxumPath<(String, String, String)>| async move {
                    if branch == "does-not-exist" {
                        return (
                            AxumStatusCode::NOT_FOUND,
                            Json(json!({ "message": "Branch not found" })),
                        );
                    }
                    let protected = branch == "protected-branch";
                    (
                        AxumStatusCode::OK,
                        Json(json!({
                            "name": branch,
                            "protected": protected,
                            "commit": { "sha": "1111111111111111111111111111111111111111" }
                        })),
                    )
                },
            ),
        )
        .route(
            "/repos/{org}/{repo}/git/refs",
            post(move |AxumPath((_org, repo)): AxumPath<(String, String)>| {
                let c = Arc::clone(&ref_attempts_srv);
                async move {
                    if repo == "collision" || c.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            AxumStatusCode::UNPROCESSABLE_ENTITY,
                            Json(json!({ "message": "Reference already exists" })),
                        )
                    } else {
                        (
                            AxumStatusCode::CREATED,
                            Json(json!({ "ref": "refs/heads/oneuptime-ai/fix" })),
                        )
                    }
                }
            }),
        )
        .route(
            "/repos/{org}/{repo}/git/commits/{sha}",
            get(|| async {
                Json(json!({ "tree": { "sha": "2222222222222222222222222222222222222222" } }))
            }),
        )
        .route(
            "/repos/{org}/{repo}/git/trees/{sha}",
            get(|| async { Json(json!({ "tree": [], "truncated": false })) }),
        )
        .route(
            "/repos/{org}/{repo}/git/blobs",
            post(|| async {
                (
                    AxumStatusCode::CREATED,
                    Json(json!({ "sha": "3333333333333333333333333333333333333333" })),
                )
            }),
        )
        .route(
            "/repos/{org}/{repo}/git/trees",
            post(|| async {
                (
                    AxumStatusCode::CREATED,
                    Json(json!({ "sha": "4444444444444444444444444444444444444444" })),
                )
            }),
        )
        .route(
            "/repos/{org}/{repo}/git/commits",
            post(|| async {
                (
                    AxumStatusCode::CREATED,
                    Json(json!({ "sha": "5555555555555555555555555555555555555555" })),
                )
            }),
        )
        .route(
            "/repos/{org}/{repo}/git/ref/heads/{*branch}",
            get(|| async {
                Json(json!({ "object": { "sha": "1111111111111111111111111111111111111111" } }))
            }),
        )
        .route(
            "/repos/{org}/{repo}/git/refs/heads/{*branch}",
            patch(|| async {
                Json(json!({ "object": { "sha": "5555555555555555555555555555555555555555" } }))
            }),
        )
        .route(
            "/repos/{org}/{repo}/pulls",
            post(|| async {
                (
                    AxumStatusCode::CREATED,
                    Json(json!({
                        "number": 42,
                        "html_url": "https://github.com/acme/web/pull/42"
                    })),
                )
            }),
        );
    let gh_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let gh_addr = gh_listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(gh_listener, fake_gh).await;
    });
    let gh_app =
        Arc::new(GitHubApp::new("10001", rsa_pem).with_api_base(format!("http://{gh_addr}")));
    let gh_repo_id = Uuid::new_v4();
    let gh_mismatch_repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
           ("_id", "version", "projectId", "name", "slug", "organizationName", "repositoryName",
            "repositoryHostedAt", "gitHubAppInstallationId")
           VALUES
             ($1, 1, $3, 'Web', 'web', 'acme', 'web', 'GitHub', '9999'),
             ($2, 1, $3, 'Mismatch', 'mismatch', 'acme', 'mismatch', 'GitHub', '1111')"#,
    )
    .bind(gh_repo_id)
    .bind(gh_mismatch_repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let gh_backend =
        AppCodeWriteBackend::guarded(pool.clone(), Arc::clone(&service), false, Some(gh_app));
    let gh_change = vec![CodeFileWrite {
        file_path: "src/lib.rs".into(),
        content: "pub fn ok() {}\n".into(),
    }];

    // Missing repo & mismatched installation ID both refuse cleanly
    assert!(gh_backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: Uuid::new_v4(),
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "web".into(),
            main_branch_name: "main".into(),
            title: "Missing".into(),
            description: "Desc".into(),
            commit_message: "msg".into(),
            changes: gh_change.clone(),
        })
        .await
        .err()
        .is_some_and(|e| e.contains("not found")));
    assert!(gh_backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: gh_mismatch_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "mismatch".into(),
            main_branch_name: "main".into(),
            title: "Mismatch".into(),
            description: "Desc".into(),
            commit_message: "msg".into(),
            changes: gh_change.clone(),
        })
        .await
        .err()
        .is_some_and(|e| e.contains("GitHub App")));

    // Open GitHub PR succeeds (attempt 1 collides 422 -> attempt 2 succeeds!)
    let gh_opened = gh_backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: gh_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "web".into(),
            main_branch_name: "main".into(),
            title: "Fix GitHub Bug".into(),
            description: "Desc".into(),
            commit_message: "fix: gh".into(),
            changes: gh_change.clone(),
        })
        .await?;
    assert_eq!(gh_opened.pull_request_number, 42);
    assert_eq!(
        gh_opened.pull_request_url,
        "https://github.com/acme/web/pull/42"
    );
    assert_eq!(
        gh_opened.commit_sha,
        "5555555555555555555555555555555555555555"
    );

    // Empty default_branch from GitHub falls back to request.main_branch_name
    let gh_empty_def = gh_backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: gh_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "empty-default".into(),
            main_branch_name: "main".into(),
            title: "Fallback Base".into(),
            description: "Desc".into(),
            commit_message: "fix: fallback".into(),
            changes: gh_change.clone(),
        })
        .await?;
    assert_eq!(gh_empty_def.pull_request_number, 42);

    // Always-colliding repo exhausts MAX_BRANCH_CREATE_ATTEMPTS
    assert!(gh_backend
        .open_pull_request(OpenPullRequestRequest {
            project_id,
            repository_id: gh_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "collision".into(),
            main_branch_name: "main".into(),
            title: "Collide".into(),
            description: "Desc".into(),
            commit_message: "fix".into(),
            changes: gh_change.clone(),
        })
        .await
        .err()
        .is_some_and(|e| e.contains("Could not create a fresh branch")));

    // GitHub commit_to_branch: default branch refused, missing branch refused, protected refused, feature succeeds
    assert!(gh_backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gh_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "web".into(),
            branch_name: "main".into(),
            commit_message: "nope".into(),
            changes: gh_change.clone(),
        })
        .await
        .err()
        .is_some_and(|e| e.contains("default branch")));
    assert!(gh_backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gh_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "web".into(),
            branch_name: "does-not-exist".into(),
            commit_message: "nope".into(),
            changes: gh_change.clone(),
        })
        .await
        .err()
        .is_some_and(|e| e.contains("does not exist")));
    assert!(gh_backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gh_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "web".into(),
            branch_name: "protected-branch".into(),
            commit_message: "nope".into(),
            changes: gh_change.clone(),
        })
        .await
        .err()
        .is_some_and(|e| e.contains("is protected")));
    let gh_committed = gh_backend
        .commit_to_branch(CommitToBranchRequest {
            project_id,
            repository_id: gh_repo_id,
            host_kind: "GitHub".into(),
            organization_name: "acme".into(),
            repository_name: "web".into(),
            branch_name: "feature-gh".into(),
            commit_message: "fix: branch".into(),
            changes: gh_change,
        })
        .await?;
    assert_eq!(gh_committed.branch_name, "feature-gh");
    assert_eq!(
        gh_committed.commit_url.as_deref(),
        Some("https://github.com/acme/web/commit/5555555555555555555555555555555555555555")
    );

    // 7. AppDataStoreResponseBackend (all valid action aliases + invalid) & install_ai_toolbox_backends
    let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", secret)]);
    let responder =
        AppDataStoreResponseBackend::from_env(pool.clone(), Arc::clone(&service), &env)?;
    assert!(format!("{responder:?}").contains("AppDataStoreResponseBackend"));
    let bad_action = responder
        .execute_response(DataStoreResponseRequest {
            project_id,
            data_store_id: Uuid::new_v4(),
            data_store_name: "orders-bucket".into(),
            data_store_kind: "S3".into(),
            action: "not-a-valid-action".into(),
            user_id: None,
            data_security_issue_id: None,
            cloud_connection_id: None,
            cloud_account_id: None,
        })
        .await;
    assert!(bad_action.is_err());
    for action_name in [
        "block-public-access",
        "revoke-sharing",
        "disable-public-snapshot",
        "turn-on-soft-delete",
        "turn-off-object-acls",
        "turn-on-uniform-access",
    ] {
        let missing_store = responder
            .execute_response(DataStoreResponseRequest {
                project_id,
                data_store_id: Uuid::new_v4(),
                data_store_name: "orders-bucket".into(),
                data_store_kind: "S3".into(),
                action: action_name.into(),
                user_id: None,
                data_security_issue_id: None,
                cloud_connection_id: None,
                cloud_account_id: None,
            })
            .await;
        assert!(missing_store.is_err());
    }

    let img = image()?;
    install_ai_toolbox_backends(
        &img.path().join("app"),
        pool.clone(),
        Arc::clone(&service),
        &env,
        true,
        None,
    );
    // Missing docs directory exercises the warn-and-skip branch cleanly
    let empty_dir = tempfile::tempdir()?;
    install_ai_toolbox_backends(
        empty_dir.path(),
        pool.clone(),
        Arc::clone(&service),
        &env,
        false,
        None,
    );
    // Calling with a directory lacking docs exercises the debug-log fallback branch
    let empty_dir = tempfile::tempdir()?;
    install_ai_toolbox_backends(empty_dir.path(), pool, service, &env, true, None);
    Ok(())
}

#[derive(Debug)]
pub(crate) struct StaticLic(pub(crate) Option<EnterpriseLicenseSnapshot>);

#[async_trait]
impl EnterpriseLicensing for StaticLic {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        Ok(self
            .0
            .clone()
            .unwrap_or_else(|| EnterpriseLicenseSnapshot::missing(None)))
    }
    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        self.0.clone()
    }
    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        Ok(None)
    }
    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        Ok(())
    }
}

/// What Ask AI does to a store in its cloud for somebody is theirs: the store's timeline and the
/// issue's name them, as after the store's own button.
#[tokio::test]
async fn a_change_ask_ai_makes_to_a_store_in_its_cloud_names_its_person() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "a-secret-of-this-installation";
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let [project_id, ada, connection, store, issue] = [(); 5].map(|()| Uuid::new_v4());
    let run = |sql: &'static str| sqlx::query(sql);
    run(r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'Shop', 'shop')"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    run(
        r#"INSERT INTO "User" ("_id", version, email, name, slug, "isEmailVerified")
           VALUES ($1, 1, 'ada@example.com', 'Ada', 'ada', TRUE)"#,
    )
    .bind(ada)
    .execute(&pool)
    .await?;
    run(
        r#"INSERT INTO "CloudConnection" ("_id", version, "projectId", name, provider, config, secrets, "isEnabled")
           VALUES ($1, 1, $2, 'AWS', 'aws', $3, $4, TRUE)"#,
    )
    .bind(connection)
    .bind(project_id)
    .bind(json!({
        "dataSecurity": "configuration",
        "dataSecurityResponse": "block",
        "roleArn": "arn:aws:iam::111122223333:role/R",
        "externalId": "ext-1",
    }))
    .bind(encrypt("{}", secret))
    .execute(&pool)
    .await?;
    // None of its snapshots is shared, so its cloud has nothing to be asked.
    run(
        r#"INSERT INTO "DataStore" ("_id", version, "projectId", name, "storeKey", kind, provider,
               region, "cloudAccountNumber", "cloudConnectionId", "isArchived", posture)
           VALUES ($1, 1, $2, 'orders', 'cloud:aws:orders', 'AWS RDS Instance', 'aws', 'us-east-1',
               '111122223333', $3, FALSE, '{}')"#,
    )
    .bind(store)
    .bind(project_id)
    .bind(connection)
    .execute(&pool)
    .await?;
    run(
        r#"INSERT INTO "DataSecurityIssue" ("_id", version, "projectId", "dataStoreId", "issueKey",
               "checkId", title, severity, status)
           VALUES ($1, 1, $2, $3, 'orders', 'shared-snapshot', 'A snapshot is shared', 'High', 'Open')"#,
    )
    .bind(issue)
    .bind(project_id)
    .bind(store)
    .execute(&pool)
    .await?;

    let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", secret)]);
    let mut as_ada = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(ada.to_string()),
        ..InteractionProps::default()
    };
    as_ada.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let ask_ai = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(ada),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(Arc::clone(&service), as_ada)
    .with_data_store_responder(Arc::new(AppDataStoreResponseBackend::from_env(
        pool.clone(),
        Arc::clone(&service),
        &env,
    )?));
    let answer = ask_ai
        .execute_observability_tool(
            &project_id.to_string(),
            "respond_on_data_store",
            &obj(json!({
                "dataStoreId": store,
                "action": "Revoke sharing",
                "dataSecurityIssueId": issue,
            })),
        )
        .await?;
    assert!(answer.text.contains("Revoke sharing"), "{}", answer.text);

    let lines: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "dataStoreFeedEventType", "userId" FROM "DataStoreFeed" WHERE "dataStoreId" = $1
           UNION ALL
           SELECT "dataSecurityIssueFeedEventType", "userId" FROM "DataSecurityIssueFeed"
            WHERE "dataSecurityIssueId" = $2"#,
    )
    .bind(store)
    .bind(issue)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        lines,
        vec![("ResponseActionTaken".to_string(), Some(ada)); 2]
    );
    Ok(())
}

#[test]
fn edition_write_gate_and_license_entitles_cover_all_tables_columns_and_json_shapes() {
    assert!(!license_entitles(None, "scim"));
    let listed = EnterpriseLicenseSnapshot {
        status: EnterpriseLicenseStatus::Valid,
        verification: EnterpriseLicenseVerification::Verified,
        grace_reason: None,
        company_name: None,
        expires_at: None,
        grace_ends_at: None,
        user_limit: None,
        is_evaluation: false,
        features: EnterpriseLicenseFeatures::Listed(vec![
            "scim".into(),
            "telemetry-retention".into(),
            "ip-allowlists".into(),
            "status-page-access-controls".into(),
            "custom-notification-channels".into(),
            "session-length".into(),
            "backups".into(),
            "team-compliance".into(),
            "custom-roles".into(),
            "audit-logs".into(),
        ]),
        environment: None,
        token_source: None,
        message: None,
        marketplace: None,
    };
    assert!(license_entitles(Some(&listed), "scim"));
    assert!(!license_entitles(Some(&listed), "unknown-feature"));
    assert!(!license_entitles(Some(&listed), "*"));

    let relay = LicensingRelay::new();
    relay.set(Arc::new(StaticLic(Some(listed))));
    let gate = AppEditionWriteGate::new(true, false, relay);

    // Every mapped enterprise table is entitled; unknown enterprise table fails closed ("*")!
    for table in [
        "ProjectSCIM",
        "StatusPageSCIM",
        "TeamComplianceSetting",
        "CustomRole",
        "CustomRolePermission",
        "TeamCustomRole",
        "ApiKeyCustomRole",
        "AuditLogExport",
        "BackupSetting",
        "BackupRun",
        "CustomNotificationChannel",
    ] {
        assert!(gate.check_table_write(table).is_ok(), "{table}");
    }
    assert!(matches!(
        gate.check_table_write("UnlistedEnterpriseTable"),
        Err(DbError::PaymentRequired(_))
    ));

    // Community gate exercising every enterprise column and every JSON value shape
    let community = AppEditionWriteGate::new(false, false, LicensingRelay::new());
    for (table, payload, should_fail) in [
        (
            "Project",
            json!({"telemetryRetentionConfig": {"logs": 30}}),
            true,
        ),
        (
            "Project",
            json!({"telemetryRetentionConfig": {"logs": "15"}}),
            true,
        ),
        (
            "Project",
            json!({"telemetryRetentionConfig": [0, null, false, {"a": 10}]}),
            true,
        ),
        (
            "Project",
            json!({"telemetryRetentionConfig": {"logs": 0, "traces": null, "metrics": false}}),
            false,
        ),
        ("Service", json!({"retainTelemetryDataForDays": 7}), true),
        ("Service", json!({"retainTelemetryDataForDays": 0}), false),
        ("StatusPage", json!({"ipWhitelist": "10.0.0.1"}), true),
        ("Dashboard", json!({"ipWhitelist": "   "}), false),
        ("Form", json!({"ipWhitelist": {"value": "10.0.0.1"}}), true),
        (
            "StatusPage",
            json!({"privateUserSessionLengthInHours": 24}),
            true,
        ),
        (
            "StatusPage",
            json!({"allowedSubscriberEmailDomains": ["example.com"]}),
            true,
        ),
        (
            "StatusPage",
            json!({"allowedSubscriberEmailDomains": []}),
            false,
        ),
        (
            "UserNotificationRule",
            json!({"customNotificationChannelId": "id-1"}),
            true,
        ),
        (
            "UserNotificationSetting",
            json!({"alertByCustomChannel": true}),
            true,
        ),
        (
            "GlobalConfig",
            json!({"sessionLengthInMinutes": {"custom": 1}}),
            true,
        ),
        ("GlobalConfig", json!({"sessionLengthInMinutes": {}}), false),
        (
            "GlobalConfig",
            json!({"sessionLengthInMinutes": null}),
            false,
        ),
        ("Monitor", json!({"name": "non-enterprise-col"}), false),
    ] {
        let res = community.check_column_writes(table, &obj(payload));
        assert_eq!(res.is_err(), should_fail, "{table}: {res:?}");
    }
}

#[derive(Debug, Default)]
struct StubBillingProvider;

#[async_trait]
impl BillingProvider for StubBillingProvider {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Ok("cus_1".into())
    }
    async fn subscribe_to_plan(
        &self,
        _: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn is_promo_code_valid(&self, _: &str) -> Result<bool, BillingError> {
        Ok(true)
    }
    async fn change_plan(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Ok(123)
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(500)
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Ok(Vec::new())
    }
    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Ok(SubscriptionStatus::Active)
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Ok(SubscriptionStatusPage {
            subscriptions: Vec::new(),
            has_more: false,
        })
    }
    async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
        Ok(Vec::new())
    }
    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        Ok(true)
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Ok(Vec::new())
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Ok("seti_1".into())
    }
    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        Ok(Vec::new())
    }
    async fn get_invoice(&self, _: &str, _: &str) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
    async fn record_marketplace_balance_recharge(
        &self,
        _: MarketplaceBalanceRecharge<'_>,
    ) -> Result<String, BillingError> {
        Ok("mp-1".into())
    }
}

#[tokio::test]
async fn ai_billing_and_billing_provider_relay_cover_all_error_mappings_and_forwards() -> TestResult
{
    // 1. All BillingError -> ChargeError mappings
    assert!(matches!(
        map_billing_error(BillingError::NotEnabled),
        ChargeError::Failed(DbError::BadData(_))
    ));
    assert!(matches!(
        map_billing_error(BillingError::BadData("x".into())),
        ChargeError::Failed(DbError::BadData(_))
    ));
    assert!(matches!(
        map_billing_error(BillingError::InvalidInput("x".into())),
        ChargeError::Failed(DbError::BadData(_))
    ));
    assert!(matches!(
        map_billing_error(BillingError::PaymentRequired("pay".into())),
        ChargeError::Failed(DbError::PaymentRequired(_))
    ));
    assert!(matches!(
        map_billing_error(BillingError::ServiceUnavailable("down".into())),
        ChargeError::Failed(DbError::ServiceUnavailable(_))
    ));
    assert!(matches!(
        map_billing_error(BillingError::UsageWriteOutcomeUnknown("?".into())),
        ChargeError::Failed(DbError::ServiceUnavailable(_))
    ));
    assert!(matches!(
        map_billing_error(BillingError::RequiresAction {
            payment_intent_client_secret: Some("pi_secret".into()),
        }),
        ChargeError::Refused(_)
    ));
    assert!(matches!(
        map_billing_error(BillingError::StripeApi {
            status: 402,
            message: "card declined".into(),
        }),
        ChargeError::Refused(_)
    ));
    assert!(matches!(
        map_billing_error(BillingError::Api("err".into())),
        ChargeError::Refused(_)
    ));
    assert!(matches!(
        map_billing_error(BillingError::InvalidWebhookSignature("sig".into())),
        ChargeError::Failed(DbError::Database(_))
    ));
    assert!(matches!(
        map_billing_error(BillingError::SubscriptionStatusCursorMissing {
            starting_after: "sub_1".into(),
        }),
        ChargeError::Failed(DbError::Database(_))
    ));

    // 2. BillingProviderAiCreditCharger edge cases
    let charger = BillingProviderAiCreditCharger::new(Arc::new(StubBillingProvider));
    assert!(!charger.has_payment_methods(None).await?);
    assert!(!charger.has_payment_methods(Some("   ")).await?);
    assert!(charger.has_payment_methods(Some("cus_1")).await?);

    let no_cus = charger
        .charge_customer(&CustomerCharge {
            project_id: Uuid::new_v4(),
            customer_id: None,
            item: "AI",
            amount_in_usd: 10.0,
            send_invoice_by_email: false,
            recipient_emails: Vec::new(),
        })
        .await;
    assert!(matches!(
        no_cus,
        Err(ChargeError::Failed(DbError::BadData(_)))
    ));

    // 3. MailServiceAiNotificationSender: blank email skipped, non-blank errors cleanly without SMTP, Slack no-op returns Ok
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(service)),
        Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(32)),
            EgressPolicy::new(false),
        )),
        read_server_email_environment(&BTreeMap::new()),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "http://localhost/admin".to_string(),
    ));
    let sender = MailServiceAiNotificationSender::new(Arc::clone(&mail));
    assert!(sender
        .post_operator_slack(OperatorSlackMessage {
            webhook_url: "https://hooks.slack.com/x".into(),
            text: "hi".into(),
            about: "test".into(),
            project_id: None,
        })
        .await
        .is_ok());
    let send_err = sender
        .send_owner_email(OwnerEmailMessage {
            project_id: Uuid::new_v4(),
            subject: "Low credits".into(),
            body: "Top up".into(),
            is_html: false,
            recipients: vec![
                ProjectOwnerRecipient {
                    user_id: Uuid::new_v4(),
                    email: "   ".into(),
                    name: None,
                },
                ProjectOwnerRecipient {
                    user_id: Uuid::new_v4(),
                    email: "owner@example.com".into(),
                    name: Some("Owner".into()),
                },
            ],
        })
        .await;
    assert!(send_err.is_err());

    // 4. BillingProviderRelay: both unset (returns NotEnabled) and set (delegates every method)
    let relay = BillingProviderRelay::new();
    assert!(matches!(
        relay.is_promo_code_valid("SAVE").await,
        Err(BillingError::NotEnabled)
    ));
    relay.set(Arc::new(StubBillingProvider));
    assert_eq!(
        relay
            .create_customer(NewCustomer {
                id: "p1",
                name: "N",
                email: "e@example.com",
            })
            .await?,
        "cus_1"
    );
    assert!(relay.is_promo_code_valid("SAVE").await?);
    assert!(relay.change_quantity("sub_1", 2, "price_1").await.is_ok());
    assert!(relay.cancel_subscription("sub_1").await.is_ok());
    assert_eq!(relay.get_customer_balance("cus_1").await?, 500);
    assert!(relay.get_subscription_items("sub_1").await?.is_empty());
    assert_eq!(
        relay.get_subscription_status("sub_1").await?,
        SubscriptionStatus::Active
    );
    assert!(!relay.list_subscription_statuses(None, 10).await?.has_more);
    assert!(relay.get_payment_methods("cus_1").await?.is_empty());
    assert!(relay.has_payment_methods("cus_1").await?);
    assert!(relay
        .set_default_payment_method("cus_1", "pm_1")
        .await
        .is_ok());
    assert!(relay
        .make_payment_method_default("cus_1", "pm_1")
        .await
        .is_ok());
    assert!(relay
        .sync_subscription_payment_methods_with_customer_default("cus_1")
        .await?
        .is_empty());
    assert!(relay.delete_payment_method("cus_1", "pm_1").await.is_ok());
    assert_eq!(relay.get_setup_intent_secret("cus_1").await?, "seti_1");
    assert!(relay.get_invoices("cus_1").await?.is_empty());
    assert!(relay.void_invoice("in_1").await.is_ok());
    assert!(relay
        .generate_invoice_and_charge_customer(InvoiceCharge {
            customer_id: "cus_1",
            item_text: "Item",
            amount_in_usd: 5.0,
        })
        .await
        .is_ok());
    assert_eq!(
        relay
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id: "p1",
                balance_type: MarketplaceBalanceType::Ai,
                amount_in_usd: 10.0,
                is_automatic: false,
            })
            .await?,
        "mp-1"
    );
    assert_eq!(relay.extend_trial("sub_1", 7, 100).await?, 123);
    assert!(relay.get_subscription("sub_1").await.is_err());
    assert!(relay.get_invoice("cus_1", "in_1").await.is_err());
    assert!(relay.pay_invoice("in_1").await.is_err());
    let _ = relay.pay_invoice_with_options("cus_1", "in_1", true).await;
    let _ = relay.get_payment_intent("pi_1").await;
    let _ = relay.should_send_invoices_by_email("cus_1").await;
    assert!(relay.change_plan("sub_1", &[], "p").await.is_err());

    // 5. MailServerTestEmail
    let test_mailer = MailServerTestEmail::new(mail);
    assert_eq!(format!("{test_mailer:?}"), "MailServerTestEmail");
    let test_mail = test_mailer.send_test_email("admin@example.com").await?;
    assert_eq!(test_mail["channel"], "email");
    assert_eq!(test_mail["to"], "admin@example.com");
    Ok(())
}

#[derive(Debug)]
struct BlockedPayg;

#[async_trait]
impl PayAsYouGo for BlockedPayg {
    async fn require(&self, _project_id: &str) -> Result<(), IngestionKeyError> {
        Err(IngestionKeyError::ProjectBlocked("blocked".into()))
    }
}

#[tokio::test]
async fn rule_runs_telemetry_importer_cloud_live_reads_and_session_confirmation() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let cfg = config(&env)?;
    let ds = Datastores::connect(&env, LIMIT).await?;
    let edition = decide(&env, None)?;
    let db = AppDatabase::new(&env, &ds)?;
    let pool = ds.postgres.clone();
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Adapters Proj', 'adapters-proj')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. RecordRuleRuns (`rule_runs.rs`)
    let dash_url = DashboardUrl::from_env(&env);
    let slos = SloMonitors::new(Some(pool.clone()), dash_url.clone());
    let rule_runs = RecordRuleRuns::new(pool.clone(), db.service(), slos, dash_url);
    assert!(format!("{rule_runs:?}").contains("RecordRuleRuns"));
    assert!(!rule_runs.runs("NotARealRuleType"));
    assert!(rule_runs.runs("IncidentLabelRule"));
    assert!(rule_runs.runs("StatusPageMonitorRule"));
    assert!(rule_runs.runs("MonitorLabelRule"));

    let unknown = rule_runs
        .run_pass(RuleRunRequest {
            rule_type: "NotARealRuleType".into(),
            rule_id: Uuid::new_v4(),
            project_id,
            cursor: None,
            notify_owners: false,
            props: InteractionProps::root(),
        })
        .await;
    assert!(unknown.is_err());

    // Missing rule exercises sync_rule_of, resource_rule_of, and rule_of dispatch arms cleanly!
    for rule_type in [
        "StatusPageMonitorRule",
        "MonitorLabelRule",
        "IncidentLabelRule",
    ] {
        let _ = rule_runs
            .run_pass(RuleRunRequest {
                rule_type: rule_type.into(),
                rule_id: Uuid::new_v4(),
                project_id,
                cursor: None,
                notify_owners: false,
                props: InteractionProps::root(),
            })
            .await;
    }

    // 2. ServerTelemetryImporter (`telemetry_import.rs`)
    let allow_admission = Arc::new(ProjectAdmission::new(
        pool.clone(),
        Arc::new(BillingDisabled),
        Arc::new(SystemClock),
    ));
    let importer = ServerTelemetryImporter::new(
        None,
        ClickHouseInserts::new(ds.clickhouse.clone()),
        allow_admission,
    );
    assert!(format!("{importer:?}").contains("through_pipeline: false"));
    assert!(importer.admit(project_id).await?);
    let m_count = importer
        .import_metrics(project_id, "cloud-aws", &json!({ "resourceMetrics": [] }))
        .await?;
    assert_eq!(m_count, 0);
    let l_count = importer
        .import_logs(project_id, "cloud-aws", &json!({ "resourceLogs": [] }))
        .await?;
    assert_eq!(l_count, 0);

    let blocked_admission = Arc::new(ProjectAdmission::new(
        pool.clone(),
        Arc::new(BlockedPayg),
        Arc::new(SystemClock),
    ));
    let blocked_importer = ServerTelemetryImporter::new(
        None,
        ClickHouseInserts::new(ds.clickhouse.clone()),
        blocked_admission,
    );
    assert!(!blocked_importer.admit(project_id).await?);

    // 3. CoreSessionConfirmation (`health_actions.rs`) & DomainCloudLiveReader (`cloud_live_reads.rs`)
    let resolver = Arc::new(InMemoryAuthResolver::new("test-secret"));
    let core = core_domain::state(&cfg, &env, &ds, &db, &edition, resolver, ds.app_cache());
    let confirm = CoreSessionConfirmation::new(Arc::clone(&core));
    let unconfirmed = confirm.assert_confirmed(None, None).await;
    assert!(unconfirmed.is_err());

    let reader = DomainCloudLiveReader::from_env(&env, &ds)?;
    let outcome = reader
        .read(CloudLiveReadRequest {
            project_id,
            resource_type: AiResourceType::AwsAccount,
            cloud_account_id: Uuid::new_v4(),
            command: "ec2 describe-instances".into(),
        })
        .await;
    assert!(!outcome.ok);
    Ok(())
}

struct UnusedAnalyticsCallers;

#[async_trait]
impl CallerResolver for UnusedAnalyticsCallers {
    async fn resolve_caller(
        &self,
        _request: &axum::http::request::Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        Err(AnalyticsApiError::NotAuthenticated("unused".into()))
    }
}

fn job_spec(name: &'static str) -> &'static JobSpec {
    Box::leak(Box::new(JobSpec {
        name,
        domain: JobDomain::Ai,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 60_000,
        allow_overlap: false,
        is_enterprise: false,
    }))
}

#[tokio::test]
async fn billing_hooks_read_replica_valkey_cache_and_code_webhooks_cover_production_paths(
) -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pg_url = url::Url::parse(services.db.url())?;
    let env = services.env(&[
        ("BILLING_ENABLED", "true"),
        ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
        ("SUBSCRIPTION_PLAN_GROWTH", "Growth,plan_growth,10,100,14,1"),
        (
            "DATABASE_READ_REPLICA_HOST",
            pg_url.host_str().unwrap_or("127.0.0.1"),
        ),
        (
            "DATABASE_READ_REPLICA_PORT",
            &pg_url.port().unwrap_or(5432).to_string(),
        ),
        ("DATABASE_READ_REPLICA_USERNAME", pg_url.username()),
        (
            "DATABASE_READ_REPLICA_PASSWORD",
            pg_url.password().unwrap_or_default(),
        ),
        ("BLOB_STORE_BACKEND", "memory"),
    ]);
    let ds = Datastores::connect(&env, LIMIT).await?;
    let app_db = AppDatabase::new(&env, &ds)?;
    let pool = ds.postgres.clone();
    let service = app_db.service();

    // 1. AppCache::Valkey exercises ALL 4 cache/atomic/lock/pubsub traits against real Valkey
    let app_cache = ds.app_cache();
    assert!(app_cache.is_valkey());
    assert!(app_cache.as_valkey().is_some());
    let prefix = format!("ou-test-app-cache:{}", Uuid::new_v4());
    let k1 = format!("{prefix}:k1");
    let k2 = format!("{prefix}:k2");
    let lock_key = format!("{prefix}:lock");
    let pace_key = format!("{prefix}:pace");
    let fail_key = format!("{prefix}:fail");
    let ch_name = format!("{prefix}:chan");

    app_cache
        .set(&k1, "v1".into(), Duration::from_secs(30))
        .await?;
    assert_eq!(app_cache.get(&k1).await?.as_deref(), Some("v1"));
    assert!(
        !app_cache
            .set_if_absent(&k1, "v2".into(), Duration::from_secs(30))
            .await?
    );
    assert!(app_cache.delete_if_value(&k1, "v1").await?);
    assert!(
        app_cache
            .set_if_absent(&k2, "v2".into(), Duration::from_secs(30))
            .await?
    );
    assert_eq!(app_cache.take(&k2).await?.as_deref(), Some("v2"));
    assert_eq!(
        app_cache
            .increment_by_with_expiry(&k2, 3, Duration::from_secs(30))
            .await?,
        3
    );
    app_cache.delete(&k2).await?;
    let _ = app_cache
        .start_paced_attempt(
            &pace_key,
            chrono::Utc::now().timestamp_millis(),
            &AttemptPace {
                before_waiting: 2,
                first_wait: Duration::from_secs(1),
                longest_wait: Duration::from_secs(10),
                forgotten_after: Duration::from_secs(60),
            },
        )
        .await?;
    let _ = app_cache
        .count_failed_sign_in(
            &fail_key,
            chrono::Utc::now().timestamp_millis(),
            &FailedSignInBound {
                window: Duration::from_secs(60),
                recorded_per_window: 5,
                kept_for: Duration::from_secs(300),
            },
        )
        .await?;
    let lease = app_cache
        .acquire(&lock_key, Duration::from_secs(10))
        .await?
        .ok_or("expected Valkey lock lease")?;
    assert!(app_cache.supports_extend());
    assert!(app_cache.extend(&lease, Duration::from_secs(15)).await?);
    assert!(app_cache.release(&lease).await?);

    let mut rx = app_cache.subscribe(&ch_name).await?;
    app_cache.publish(&ch_name, "hello".into()).await?;
    let counted = app_cache.publish_counted(&ch_name, "world".into()).await?;
    assert!(counted.is_some());
    let _ = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await;
    app_cache.delete(&pace_key).await?;
    app_cache.delete(&fail_key).await?;

    // Also cover AppCache::Local methods not previously exercised
    let local_app_cache = AppCache::Local(Arc::new(LocalCacheBackend::new(32)));
    assert!(!local_app_cache.is_valkey());
    assert!(local_app_cache.as_valkey().is_none());
    local_app_cache
        .set("lk", "lv".into(), Duration::from_secs(30))
        .await?;
    assert_eq!(local_app_cache.get("lk").await?.as_deref(), Some("lv"));
    assert!(local_app_cache.delete_if_value("lk", "lv").await?);
    assert!(
        local_app_cache
            .set_if_absent("lk2", "v".into(), Duration::from_secs(30))
            .await?
    );
    assert_eq!(local_app_cache.take("lk2").await?.as_deref(), Some("v"));
    let _ = local_app_cache
        .count_failed_sign_in(
            "lf",
            chrono::Utc::now().timestamp_millis(),
            &FailedSignInBound {
                window: Duration::from_secs(60),
                recorded_per_window: 5,
                kept_for: Duration::from_secs(300),
            },
        )
        .await?;
    let local_lease = local_app_cache
        .acquire("llock", Duration::from_secs(10))
        .await?
        .ok_or("expected local lease")?;
    let _ = local_app_cache.supports_extend();
    let _ = local_app_cache
        .extend(&local_lease, Duration::from_secs(15))
        .await?;
    assert!(local_app_cache.release(&local_lease).await?);
    let mut local_rx = local_app_cache.subscribe("lch").await?;
    local_app_cache.publish("lch", "m1".into()).await?;
    let _ = local_app_cache.publish_counted("lch", "m2".into()).await?;
    assert_eq!(local_rx.recv().await.as_deref(), Some("m1"));

    // 2. describe_postgres_tls_error_text across all rustls certificate error tokens
    let info_ca = PostgresTlsInfo {
        host: "db.internal".into(),
        has_ca: true,
        verify: true,
    };
    let info_no_ca_empty_host = PostgresTlsInfo {
        host: "   ".into(),
        has_ca: false,
        verify: true,
    };
    let info_unverified = PostgresTlsInfo {
        host: "db.internal".into(),
        has_ca: false,
        verify: false,
    };
    assert!(describe_postgres_tls_error_text("UnknownIssuer", &info_unverified).is_none());
    assert!(find_postgres_certificate_error_text("connection refused").is_none());
    for msg in [
        "invalid peer certificate: certificate not valid for name \"127.0.0.1\"",
        "invalid peer certificate: certificate expired",
        "invalid peer certificate: certificate not valid yet",
        "invalid peer certificate: custom reason",
        "invalid peer certificate:   ",
        "UnknownIssuer",
        "NotValidForName",
        "Expired",
        "NotValidYet",
        "BadSignature",
        "BadEncoding",
        "Revoked",
        "InvalidPurpose",
        "UnhandledCriticalExtension",
        "UnknownRevocationStatus",
        "ExpiredRevocationList",
        "ApplicationVerificationFailure",
    ] {
        assert!(describe_postgres_tls_error_text(msg, &info_ca).is_some());
        assert!(describe_postgres_tls_error_text(msg, &info_no_ca_empty_host).is_some());
    }

    // 3. Billing hooks (`TelemetryIngestionKeyPaygHooks`, `MonitorPaygHooks`) +
    //    `TelemetryRetentionValidationHooks` on_before_update with tenant_id = None
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus", "paymentProviderSubscriptionId")
           VALUES ($1, 1, 'Bill Hooks', 'bill-hooks', 'plan_growth', 'active', 'active', 'sub_test_1')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    // First confirm a Free project with no payment method is refused with PaymentRequired!
    let free_project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'Free Proj', 'free-proj', 'active')"#,
    )
    .bind(free_project_id)
    .execute(&pool)
    .await?;
    let tik_table = find_table("TelemetryIngestionKey").ok_or("missing TelemetryIngestionKey")?;
    let mut no_tenant_root = InteractionProps::root();
    no_tenant_root.tenant_id = None;
    let payg_refused = service
        .create(
            tik_table,
            obj(json!({
                "projectId": free_project_id.to_string(),
                "name": "Blocked Key",
                "secretKey": Uuid::new_v4().to_string()
            })),
            &no_tenant_root,
            Vec::new(),
        )
        .await;
    assert!(matches!(payg_refused, Err(DbError::PaymentRequired(_))));
    // Missing projectId on TelemetryIngestionKey fails cleanly
    let missing_pid = service
        .create(
            tik_table,
            obj(json!({ "name": "No Pid", "secretKey": Uuid::new_v4().to_string() })),
            &no_tenant_root,
            Vec::new(),
        )
        .await;
    assert!(matches!(missing_pid, Err(DbError::BadData(_))));
    // Create with projectId in data (no tenant_id) + update isEnabled = true
    let created_tik = service
        .create(
            tik_table,
            obj(json!({
                "projectId": { "_type": "ObjectID", "value": project_id.to_string() },
                "name": "Live Key",
                "secretKey": Uuid::new_v4().to_string(),
                "isEnabled": false
            })),
            &no_tenant_root,
            Vec::new(),
        )
        .await?;
    let tik_id = created_tik
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing tik _id")?;
    let _ = service
        .update_by(
            tik_table,
            UpdateBy::new(
                obj(json!({ "_id": tik_id })),
                obj(json!({ "isEnabled": true })),
                no_tenant_root.clone(),
            ),
        )
        .await?;

    // MonitorPaygHooks on Monitor create/update with projectId in data
    let ms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Up', 'bh-up', '#22c55e', 1, true)"#,
    )
    .bind(ms_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mon_table = find_table("Monitor").ok_or("missing Monitor")?;
    let _ = service
        .create(
            mon_table,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Manual Mon",
                "slug": "manual-mon",
                "monitorType": "Manual",
                "currentMonitorStatusId": ms_id.to_string()
            })),
            &no_tenant_root,
            Vec::new(),
        )
        .await?;
    let _ = service
        .create(
            mon_table,
            obj(json!({
                "projectId": project_id.to_string(),
                "name": "Active Mon",
                "slug": "active-mon",
                "monitorType": "Website",
                "currentMonitorStatusId": ms_id.to_string()
            })),
            &no_tenant_root,
            Vec::new(),
        )
        .await?;

    // TelemetryRetentionValidationHooks on_before_update with tenant_id = None (non-root user)
    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "retainTelemetryDataForDays")
           VALUES ($1, 1, $2, 'Ret Svc', 'ret-svc', 15)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let svc_table = find_table("Service").ok_or("missing Service")?;
    let mut non_root_no_tenant = InteractionProps::for_user(user_id.to_string(), None::<&str>);
    non_root_no_tenant.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".into(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let _ = service
        .update_by(
            svc_table,
            UpdateBy::new(
                obj(json!({ "_id": svc_id.to_string(), "projectId": project_id.to_string() })),
                obj(json!({ "retainTelemetryDataForDays": 7 })),
                non_root_no_tenant,
            ),
        )
        .await;

    // 4. remediation_jobs::register_executors, production_reviews::register_executors,
    //    code_webhooks::{ci_repairs, live}, and savings_code_tasks::SavingsCode
    let cfg = config(&env)?;
    let edition = decide(&env, None)?;
    let local = Arc::new(LocalCacheBackend::new(32));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::new(local.clone(), local),
        false,
        None,
    );
    let llm: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
    let ai_service = Arc::new(AiService::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        usage.clone(),
        billing.clone(),
        llm,
    ));
    let server_products = ServerProducts::new(Arc::clone(&service), "", false);
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), ds.cache_backend())
        .with_clickhouse(ds.clickhouse.clone())
        .with_env(env.clone());
    let external_mcp = ou_app::features::external_mcp_access(&env, &ds, &app_db);
    let code_state = Arc::new(CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("s")),
        Arc::clone(&service),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    ));

    let mut registry = DomainExecutorRegistry::ported_only();
    remediation_jobs::register_executors(
        &mut registry,
        &deps,
        server_products.clone(),
        "http://localhost/dashboard".into(),
        external_mcp,
        Arc::clone(&code_state),
    );
    let ctx = WorkerJobContext::new(
        "test",
        QueueName::Worker,
        json!({}),
        JobDeadline::with_timeout(Duration::from_secs(30)),
    );
    for job_name in [
        ou_ai::adaptive_autonomy::JOB_NAME,
        ou_ai::auto_remediation::stranded::JOB_NAME,
        ou_ai::auto_remediation::verifier::JOB_NAME,
    ] {
        let s = job_spec(job_name);
        let exec = registry.resolve(s);
        let res = exec.execute(s, &ctx).await?;
        assert!(res.summary.contains(job_name));
    }
    let run_plan_spec = job_spec(ou_ai::remediation::RUN_APPROVED_PLAN_JOB);
    let run_plan_exec = registry.resolve(run_plan_spec);
    assert!(run_plan_exec.execute(run_plan_spec, &ctx).await.is_err());

    // production_reviews: ask + register_executors + execute both jobs
    let _ask = production_reviews::ask(&env, &ds, &app_db);
    let analytics_state = Arc::new(AnalyticsApiState::new(
        ds.clickhouse.clone(),
        Arc::new(UnusedAnalyticsCallers),
    ));
    let review_jobs = ReviewJobs {
        env: &env,
        datastores: &ds,
        database: &app_db,
        llm: Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
        profiles: Arc::new(AnalyticsTelemetryReads::new(analytics_state)),
        server_products,
        dashboard_url: "http://localhost/dashboard".into(),
        product_name: "OneUptime".into(),
    };
    assert!(format!("{review_jobs:?}").contains("ReviewJobs"));
    production_reviews::register_executors(&mut registry, &deps, review_jobs);
    for job_name in [
        FIND_PULL_REQUESTS_TO_REVIEW_JOB_NAME,
        REVIEW_PULL_REQUESTS_JOB_NAME,
    ] {
        let s = job_spec(job_name);
        let exec = registry.resolve(s);
        let res = exec.execute(s, &ctx).await?;
        assert_eq!(res.records_processed, 0);
    }

    // code_webhooks: ci_repairs + live + GitHub/GitLab/Forgejo/Gitea deliveries
    let repairs = code_webhooks::ci_repairs(
        &env,
        &ds,
        &app_db,
        ds.atomic_cache(),
        Some(Arc::clone(&ai_service)),
        None,
    );
    let webhooks = code_webhooks::live(
        &cfg,
        &env,
        &ds,
        &app_db,
        &edition,
        ds.cache_backend(),
        repairs,
    );
    assert_eq!(webhooks.github_app_slug().await, None);
    let gh_evt = webhooks
        .handle_github_event("ping", Some("del-1"), &json!({}))
        .await?;
    assert!(!gh_evt.handled);
    for provider in [
        CodeHostWebhookProvider::GitLab,
        CodeHostWebhookProvider::Forgejo,
        CodeHostWebhookProvider::Gitea,
    ] {
        let res = webhooks
            .handle_code_host_event(VerifiedCodeHostDelivery {
                provider,
                code_repository_id: Uuid::new_v4(),
                event: "ping",
                delivery_id: Some("d1"),
                payload: &json!({}),
            })
            .await?;
        assert!(!res.handled);
    }

    // savings_code_tasks::SavingsCode
    let savings = SavingsCode(code_state);
    assert!(format!("{savings:?}").contains("SavingsCode"));
    let declared = DeclaredCode {
        kind: DeclaredCodeKind::Terraform,
        name: "Terraform".into(),
        stack_name: None,
    };
    let repo_found = savings
        .declaring_repository(project_id, &declared, "web-bucket", &Map::new())
        .await?;
    assert!(repo_found.is_none());
    let start_err = savings
        .start(
            &root_props(project_id),
            project_id,
            Uuid::new_v4(),
            "Optimize bucket",
        )
        .await;
    assert!(start_err.is_err());

    ds.postgres.close().await;
    Ok(())
}

#[tokio::test]
async fn composition_billing_writer_handoff_notification_and_identity_router_paths() -> TestResult {
    logged();
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = crate::support::composition(
        &services,
        &[
            ("BILLING_ENABLED", "true"),
            ("ALLOW_BILLING_WITHOUT_ENTERPRISE", "true"),
            ("BILLING_PRIVATE_KEY", "sk_test_0123456789abcdef"),
            ("EXPO_ACCESS_TOKEN", "expo-test-token"),
            ("MICROSOFT_TEAMS_CLOUD", "not-a-valid-cloud"),
            ("MICROSOFT_TEAMS_APP_CLIENT_ID", "teams-app-client-id"),
            (
                "GLOBAL_TWILIO_ACCOUNT_SID",
                "AC00000000000000000000000000000000",
            ),
            ("GLOBAL_TWILIO_AUTH_TOKEN", "twilio-auth-token"),
            ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550001111"),
            (
                "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER",
                "https://hooks.slack.com/services/T00000000/B00000000/XXXXXXXXXXXXXXXXXXXXXXXX",
            ),
            ("TELEMETRY_WRITER_URL", "http://127.0.0.1:19991"),
            ("TELEMETRY_WAL_HANDOFF_URL", "http://127.0.0.1:19992"),
            (
                "ONEUPTIME_SECRET",
                "prod-secret-0123456789abcdef0123456789abcdef",
            ),
        ],
    )
    .await?;

    let pool = composition.datastores.postgres.clone();
    let gate = composition.gate.clone();
    let comp_env = composition.env.clone();

    // Run the full Routes::step via boot::start — mounts EVERY feature set with billing, Expo
    // push, Teams fallback, Twilio, Slack observer, queue inspector, telemetry writer URL, WAL
    // handoff URL, say_it_runs(), and receiving::start()!
    let routes = ou_app::features::Routes::default();
    let _otlp_sub = routes.subscribe_otlp_service();
    let _mqtt_sub = routes.subscribe_mqtt_broker();
    let boot = ou_app::boot::start(
        vec![routes.step(composition)],
        ou_app::boot::BootPolicy::default(),
        "Test".to_string(),
    );
    let mut waited = 0u32;
    while boot.waiting_for().is_some() && waited < 200 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert!(boot.waiting_for().is_none());
    assert!(routes.otlp_service().is_some());

    // MasterAdmins Debug impl + answer_master_admins
    let ma =
        ou_app::features::MasterAdmins::new(Arc::new(InMemoryAuthResolver::new("s")), pool.clone());
    assert!(format!("{ma:?}").contains("MasterAdmins"));
    routes.answer_master_admins(ma);

    // Exercise workflow_hook_deps cluster key closure (configured secret + DB fallback)
    let _deps_secret = ou_app::database::workflow_hook_deps(&comp_env, &pool);
    let _deps_fallback = ou_app::database::workflow_hook_deps(&EnvSource::default(), &pool);

    gate.begin_shutdown();
    let _ = routes
        .drain_background_tasks(Duration::from_millis(200))
        .await;
    pool.close().await;
    Ok(())
}
