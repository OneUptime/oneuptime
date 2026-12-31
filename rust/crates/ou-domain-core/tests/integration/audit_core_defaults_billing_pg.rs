//! Live PostgreSQL integration tests for `#16207` (`CORE-P2-1`):
//! - `project_defaults/async_guards.rs`: all 9 async project/policy validation guards
//! - `project_defaults/leave_project.rs`: leave-project cleanup + `smallint` `"order"` regression
//! - `billing_projects.rs`: marketplace/fallback change-plan, extend-trial invoice voiding,
//!   adjust-balance (Add/Deduct/Set on SmsOrCall & AI), admin-invoices, admin-void-invoice, delete-project
//! - `projects/companion.rs`, `projects/names_impact.rs`, `projects/team_members.rs`

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::routing::post;
use axum::{Json as AxumJson, Router};
use bytes::Bytes;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use ou_admin::clickhouse_health::INSERT_BACKPRESSURE_KEY;
use ou_base_api::{
    authenticate_request, AuthRequestInput, AuthResolver, InMemoryAuthResolver,
    McpDelegationClaims, PgAuthResolver, PgAuthSettings, ProjectAuthState, UserSessionClaims,
    HEADER_MCP_DELEGATION, HEADER_PROJECT_ID,
};
use ou_billing::{
    BillingError, BillingProvider, BillingSettings, BillingSubscription, ChangePlanOutcome,
    ChangePlanRequest, ExtendTrialRequest, Invoice, InvoiceCharge, InvoicePaymentResult,
    MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions, NewCustomer, PaymentMethod,
    PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec,
    SubscriptionPlans, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend, PubSubBackend};
use ou_crypto::{encrypt as encrypt_secret_value, legacy_hash_bare};
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::metadata::find_table;
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::service::{
    CountByGroupExecRequest, CountByGroupResult, CountExecRequest, DeleteExecRequest,
    DeleteExecResult, FindExecRequest, InsertExecRequest, InsertExecResult, LockListExecRequest,
    LockedList, PgExecutor, UpdateExecRequest,
};
use ou_db_pg::testing::{fresh_pool, owed_notices};
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, DbError, DeleteBy, HookContext,
    InteractionProps, ModelHooks, OnDelete, PermissionRefreshRelay, PgHookRegistry, PgRow,
    PgService, PgServiceConfig, PlanType, RbacEngine, SqlxPgExecutor, StepsLeft, UpdateBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::billing_projects::{
    billing_error_to_domain, format_usd_amount_text, PlanChanged, ProjectBillingHooks,
};
use ou_domain_core::custom_domain_certificates::orders::{
    CertificateAuthority, CertificateOrderError, CertificateOrderFailureCause,
    CertificateOrderOutcome, CertificateOrderReason, CertificateOrders, CnameCheck, FirstOrder,
    OnDemandClaim, OrderCert, OrderFailure, OrderLimit, OrderShare, RecordAsOrdered,
};
use ou_domain_core::github::{
    compute_code_host_hmac_sha256, handle_auth_callback, handle_code_host_webhook,
    handle_connect_existing_url, handle_github_webhook, handle_install_url,
    handle_installation_choices, handle_interactive_webhook_event, CodeHostWebhookProvider,
    CodeWebhookHandler, GitHubWebhookHandlingResult, VerifiedCodeHostDelivery,
};
use ou_domain_core::hooks::{
    register_model_hooks_with_billing, ProjectBillingConfig, ProjectHooks,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::project_defaults::{
    apply_call_voice_rules, apply_creator_checks_and_contact,
    assert_incoming_request_secret_can_turn_on, assert_kept_postmortem_statuses_are_the_projects,
    assert_project_telemetry_retention_within_limit, assert_public_note_approval_can_turn_on,
    assert_require_on_call_policy_can_turn_on, assert_severities_let_through_are_the_projects,
    check_numbers_start_above_highest, check_security_case_ai_hold_priority,
    count_incoming_request_secrets, end_on_call_time_logs_for_team, leave_project, LeftProject,
};
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, DomainError, GitHubAppConfig, GitHubClient,
    GitHubInstallationRepository, GitHubUserInstallation, InMemoryCoreStore, ProjectRecord,
    TeamMemberRecord, UserRecord,
};
use ou_model_hooks::api_key::API_KEY_CACHE_GENERATION_NAMESPACE;
use ou_model_hooks::cache_generations::format_cache_key;
use ou_model_hooks::deps::HookCache;
use ou_model_hooks::resource_defaults::TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE;
use ou_model_hooks::ScheduleRosterRefresherRelay;
use ou_notifications::operator_slack::OperatorSlackWebhooks;
use ou_notifications::slack::SlackClient;
use ou_security::ManualClock;
use ou_telemetry::ingestion_keys::{
    BillingDisabled, IngestionKeyError, KeySecrets, PgIngestionKeys, ProjectAdmission,
};
use ou_telemetry::ttl_cache::ManualClock as TelemetryManualClock;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "audit-core-defaults-billing-jwt-secret";
const ENC_SECRET: &str = "audit-core-defaults-billing-enc-secret";

fn make_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

fn make_update_by(project_id: Uuid, data: PgRow) -> UpdateBy {
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(project_id.to_string()));
    UpdateBy::new(query, data, InteractionProps::root())
}

async fn insert_user(pool: &PgPool, email: &str, name: &str, is_master: bool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked", "companyName", "companyPhoneNumber")
           VALUES ($1, 1, $2, $3, $4, $5, false, 'Acme Corp', '+15550001111')"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("u-{}", id.simple()))
    .bind(is_master)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_project(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "planName")
           VALUES ($1, 1, $2, $3, 'Growth')"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn req_json(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    tenant_id: Option<&str>,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let full_uri = if uri.starts_with("/api") {
        uri.to_string()
    } else {
        format!("/api{uri}")
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(full_uri)
        .header("authorization", format!("Bearer {token}"));
    if let Some(tid) = tenant_id {
        builder = builder.header(HEADER_PROJECT_ID, tid);
    }
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&v)?))?,
        None => builder.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[derive(Debug, Default)]
struct MockBillingState {
    invoices: Vec<Invoice>,
    get_invoices_fail: Option<String>,
    void_fail_ids: HashSet<String>,
    get_invoice_override: Option<Result<Invoice, BillingError>>,
    fallback_change_plan: bool,
    extend_trial_fallback: bool,
    cancelled_subs: Vec<String>,
}

#[derive(Debug, Default)]
struct MockBilling {
    inner: Mutex<MockBillingState>,
}

#[async_trait]
impl BillingProvider for MockBilling {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Ok("cus_mock".to_string())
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
    async fn cancel_subscription(&self, sub_id: &str) -> Result<(), BillingError> {
        self.inner.lock().cancelled_subs.push(sub_id.to_string());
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
    async fn pay_invoice(&self, id: &str) -> Result<InvoicePaymentResult, BillingError> {
        Ok(InvoicePaymentResult {
            invoice_id: id.to_string(),
            status: "paid".to_string(),
        })
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(0)
    }
    async fn change_plan(
        &self,
        sub_id: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: sub_id.to_string(),
            customer_id: "cus_mock".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: Some((Utc::now() + ChronoDuration::days(10)).timestamp()),
            collection_method: None,
        })
    }
    async fn change_plan_full(
        &self,
        req: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        if self.inner.lock().fallback_change_plan {
            return Err(BillingError::NotEnabled);
        }
        Ok(ChangePlanOutcome {
            subscription_id: req.subscription_id.to_string(),
            metered_subscription_id: req.metered_subscription_id.unwrap_or_default().to_string(),
            trial_ends_at: req.end_trial_at,
            subscription_ids_pending_cancellation: Vec::new(),
        })
    }
    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn extend_trial(&self, _: &str, days: u32, now_unix: i64) -> Result<i64, BillingError> {
        Ok(now_unix + i64::from(days) * 86_400)
    }
    async fn extend_trial_to_date(&self, _: ExtendTrialRequest<'_>) -> Result<(), BillingError> {
        if self.inner.lock().extend_trial_fallback {
            return Err(BillingError::NotEnabled);
        }
        Ok(())
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Ok(Vec::new())
    }
    async fn get_subscription(&self, id: &str) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: id.to_string(),
            customer_id: "cus_mock".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: None,
            collection_method: None,
        })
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
        Ok("seti_mock".to_string())
    }
    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        let st = self.inner.lock();
        if let Some(ref msg) = st.get_invoices_fail {
            return Err(BillingError::StripeApi {
                status: 500,
                message: msg.clone(),
            });
        }
        Ok(st.invoices.clone())
    }
    async fn get_invoice(&self, _: &str, invoice_id: &str) -> Result<Invoice, BillingError> {
        let st = self.inner.lock();
        if let Some(ref ov) = st.get_invoice_override {
            return ov.clone();
        }
        st.invoices
            .iter()
            .find(|i| i.id == invoice_id)
            .cloned()
            .ok_or_else(|| BillingError::StripeApi {
                status: 404,
                message: "No such invoice".to_string(),
            })
    }
    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        let st = self.inner.lock();
        if st.void_fail_ids.contains(invoice_id) {
            return Err(BillingError::StripeApi {
                status: 400,
                message: "cannot void".to_string(),
            });
        }
        Ok(())
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
}

#[derive(Debug, Default)]
struct RecordingBillingHooks {
    plan_changes: Mutex<Vec<PlanChanged>>,
    marketplace_changes: Mutex<Vec<(Uuid, String, String)>>,
}

/// The job that would tell people what [`RecordingBillingHooks`] says they are owed.
const PLAN_NOTICE_JOB: &str = "Test:TellOfPlan";

#[async_trait]
impl ProjectBillingHooks for RecordingBillingHooks {
    fn owed_for(&self, change: &PlanChanged) -> Option<OwedNotice> {
        let moved = json!([change.project_id, change.from_plan_id, change.to_plan_id]);
        Some(OwedNotice::new(PLAN_NOTICE_JOB, moved.to_string(), moved))
    }

    async fn after_plan_change(&self, changed: &PlanChanged) {
        self.plan_changes.lock().push(changed.clone());
    }
    async fn after_marketplace_plan_change(
        &self,
        project_id: Uuid,
        marketplace: &str,
        plan_id: &str,
    ) {
        self.marketplace_changes.lock().push((
            project_id,
            marketplace.to_string(),
            plan_id.to_string(),
        ));
    }
}

// ============================================================================
// 1. project_defaults/async_guards.rs — all 9 guards on live PostgreSQL
// ============================================================================

#[tokio::test]
async fn async_guards_cover_call_voice_creator_approval_oncall_secrets_retention_and_priorities(
) -> TestResult {
    let (_db, pool_owned) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool_owned;
    let svc = make_service(pool);
    let project_table = find_table("Project").ok_or("Project table missing")?;
    let user_id = insert_user(pool, "creator@acme.test", "Creator One", false).await?;
    let project_id = insert_project(pool, "Alpha").await?;
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Owners', 'owners')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    // GlobalConfig row with letProjectsChooseCallVoice=false, disableUserProjectCreation=true, maxTelemetryRetentionInDays=30
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "letProjectsChooseCallVoice" = false,
               "disableUserProjectCreation" = true,
               "maxTelemetryRetentionInDays" = 30"#,
    )
    .execute(pool)
    .await?;

    // 1. apply_call_voice_rules
    let user_props = InteractionProps {
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    let mut row = PgRow::new();
    row.insert("callVoice".to_string(), Value::Null);
    apply_call_voice_rules(&svc, &mut row, &user_props, false).await?;
    row.insert("callVoice".to_string(), json!(42));
    assert!(apply_call_voice_rules(&svc, &mut row, &user_props, false)
        .await
        .is_err());
    row.insert("callVoice".to_string(), json!("  "));
    apply_call_voice_rules(&svc, &mut row, &user_props, false).await?;
    assert_eq!(row.get("callVoice"), Some(&Value::Null));
    row.insert("callVoice".to_string(), json!("InvalidVoice"));
    assert!(apply_call_voice_rules(&svc, &mut row, &user_props, false)
        .await
        .is_err());
    row.insert("callVoice".to_string(), json!("Polly.Joanna-Neural"));
    assert!(apply_call_voice_rules(&svc, &mut row, &user_props, true)
        .await
        .is_err());
    assert!(apply_call_voice_rules(&svc, &mut row, &user_props, false)
        .await
        .is_err());
    apply_call_voice_rules(&svc, &mut row, &InteractionProps::root(), true).await?;
    assert_eq!(row.get("callVoice"), Some(&json!("Polly.Joanna-Neural")));
    sqlx::query(r#"UPDATE "GlobalConfig" SET "letProjectsChooseCallVoice" = true"#)
        .execute(pool)
        .await?;
    apply_call_voice_rules(&svc, &mut row, &user_props, false).await?;
    // The environment wins over the switch; neither yes nor no is no (#17546).
    let variable = "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE";
    for (said, is_on, may_choose) in [
        ("true", false, true),
        ("false", true, false),
        ("maybe", true, false),
    ] {
        std::env::set_var(variable, said);
        sqlx::query(r#"UPDATE "GlobalConfig" SET "letProjectsChooseCallVoice" = $1"#)
            .bind(is_on)
            .execute(pool)
            .await?;
        let saved = apply_call_voice_rules(&svc, &mut row, &user_props, false).await;
        assert_eq!(saved.is_ok(), may_choose, "{said}: {saved:?}");
    }
    std::env::remove_var(variable);

    // 2. apply_creator_checks_and_contact
    let mut empty_name = PgRow::new();
    assert!(
        apply_creator_checks_and_contact(&svc, project_table, &mut empty_name, &user_props)
            .await
            .is_err()
    );
    let mut anon_row = PgRow::new();
    anon_row.insert("name".to_string(), json!("NewProj"));
    assert!(apply_creator_checks_and_contact(
        &svc,
        project_table,
        &mut anon_row,
        &InteractionProps::default()
    )
    .await
    .is_err());
    let missing_user_props = InteractionProps {
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    assert!(apply_creator_checks_and_contact(
        &svc,
        project_table,
        &mut anon_row,
        &missing_user_props
    )
    .await
    .is_err());
    // Restricted by disableUserProjectCreation=true for non-master user
    let mut restricted = PgRow::new();
    restricted.insert("name".to_string(), json!("Restricted"));
    assert!(
        apply_creator_checks_and_contact(&svc, project_table, &mut restricted, &user_props)
            .await
            .is_err()
    );
    sqlx::query(r#"UPDATE "GlobalConfig" SET "disableUserProjectCreation" = false"#)
        .execute(pool)
        .await?;
    // Duplicate name for creator refused
    let mut dup_row = PgRow::new();
    dup_row.insert("name".to_string(), json!("  alpha "));
    assert!(
        apply_creator_checks_and_contact(&svc, project_table, &mut dup_row, &user_props)
            .await
            .is_err()
    );
    // Fresh name succeeds and copies contact fields
    let mut ok_row = PgRow::new();
    ok_row.insert("name".to_string(), json!("Beta"));
    apply_creator_checks_and_contact(&svc, project_table, &mut ok_row, &user_props).await?;
    assert_eq!(ok_row.get("createdOwnerName"), Some(&json!("Creator One")));
    assert_eq!(
        ok_row.get("createdOwnerEmail"),
        Some(&json!("creator@acme.test"))
    );

    // 3. assert_public_note_approval_can_turn_on
    let mut upd_inc = make_update_by(
        project_id,
        PgRow::from_iter([
            (
                "requireApprovalForIncidentPublicNotes".to_string(),
                json!(true),
            ),
            (
                "requireApprovalForScheduledMaintenancePublicNotes".to_string(),
                json!(true),
            ),
        ]),
    );
    assert!(
        assert_public_note_approval_can_turn_on(&svc, project_table, &mut upd_inc)
            .await
            .is_err()
    );
    let step_inc = Uuid::new_v4();
    let step_mnt = Uuid::new_v4();
    for (sid, ev) in [(step_inc, "Incident"), (step_mnt, "ScheduledMaintenance")] {
        sqlx::query(
            r#"INSERT INTO "PublicNoteApprovalStep" ("_id", "version", "projectId", "eventType", "order")
               VALUES ($1, 1, $2, $3, 1)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(ev)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId") VALUES ($1, $2)"#,
        )
        .bind(sid)
        .bind(user_id)
        .execute(pool)
        .await?;
    }
    let mut upd_inc_ok = make_update_by(
        project_id,
        PgRow::from_iter([
            (
                "requireApprovalForIncidentPublicNotes".to_string(),
                json!(true),
            ),
            (
                "requireApprovalForScheduledMaintenancePublicNotes".to_string(),
                json!(true),
            ),
        ]),
    );
    assert_public_note_approval_can_turn_on(&svc, project_table, &mut upd_inc_ok).await?;

    // 4. assert_require_on_call_policy_can_turn_on
    let mut upd_oc = make_update_by(
        project_id,
        PgRow::from_iter([(
            "requireOnCallPolicyWhenDeclaringIncident".to_string(),
            json!(true),
        )]),
    );
    assert!(
        assert_require_on_call_policy_can_turn_on(&svc, project_table, &mut upd_oc)
            .await
            .is_err()
    );
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Primary', 'primary', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    let mut upd_oc_ok = make_update_by(
        project_id,
        PgRow::from_iter([(
            "requireOnCallPolicyWhenDeclaringIncident".to_string(),
            json!(true),
        )]),
    );
    assert_require_on_call_policy_can_turn_on(&svc, project_table, &mut upd_oc_ok).await?;

    // 5. count_incoming_request_secrets & assert_incoming_request_secret_can_turn_on
    assert_eq!(
        count_incoming_request_secrets(&svc, "not-a-uuid", &HashSet::new()).await?,
        (0, 0)
    );
    let mut upd_sec = make_update_by(
        project_id,
        PgRow::from_iter([("requireIncomingRequestSecret".to_string(), json!(true))]),
    );
    assert!(
        assert_incoming_request_secret_can_turn_on(&svc, project_table, &mut upd_sec)
            .await
            .is_err()
    );
    // Secret covering Specific Monitors with 0 monitors -> total=1, covering=0 -> refused!
    let sec_uncov = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "secretValue", "monitorAccess")
           VALUES ($1, 1, $2, 'EmptyScope', 'hash1', 'Specific Monitors')"#,
    )
    .bind(sec_uncov)
    .bind(project_id)
    .execute(pool)
    .await?;
    let mut upd_sec2 = make_update_by(
        project_id,
        PgRow::from_iter([("requireIncomingRequestSecret".to_string(), json!(true))]),
    );
    assert!(
        assert_incoming_request_secret_can_turn_on(&svc, project_table, &mut upd_sec2)
            .await
            .is_err()
    );
    // Secret covering All Monitors -> succeeds (and excluded_ids skips it)
    let sec_all = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "secretValue", "monitorAccess")
           VALUES ($1, 1, $2, 'AllScope', 'hash2', 'All Monitors')"#,
    )
    .bind(sec_all)
    .bind(project_id)
    .execute(pool)
    .await?;
    assert_eq!(
        count_incoming_request_secrets(
            &svc,
            &project_id.to_string(),
            &HashSet::from([sec_all.to_string().to_ascii_lowercase()])
        )
        .await?,
        (1, 0)
    );
    let mut upd_sec3 = make_update_by(
        project_id,
        PgRow::from_iter([("requireIncomingRequestSecret".to_string(), json!(true))]),
    );
    assert_incoming_request_secret_can_turn_on(&svc, project_table, &mut upd_sec3).await?;

    // 6. assert_kept_postmortem_statuses_are_the_projects
    let pm_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPostmortemStatus" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Completed', 'completed', '#00ff00', 1)"#,
    )
    .bind(pm_status_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let mut upd_pm_bad = make_update_by(
        project_id,
        PgRow::from_iter([(
            "keepIncidentsInPostmortemStatusIds".to_string(),
            json!([Uuid::new_v4().to_string()]),
        )]),
    );
    assert!(
        assert_kept_postmortem_statuses_are_the_projects(&svc, project_table, &mut upd_pm_bad)
            .await
            .is_err()
    );
    let mut upd_pm_ok = make_update_by(
        project_id,
        PgRow::from_iter([(
            "keepIncidentsInPostmortemStatusIds".to_string(),
            json!([pm_status_id.to_string()]),
        )]),
    );
    assert_kept_postmortem_statuses_are_the_projects(&svc, project_table, &mut upd_pm_ok).await?;

    // 6b. assert_severities_let_through_are_the_projects
    let (incident_severity, alert_severity, of_another_project) =
        (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let other_project = insert_project(pool, "Beta").await?;
    for (table, id, project) in [
        ("IncidentSeverity", incident_severity, project_id),
        ("AlertSeverity", alert_severity, project_id),
        ("AlertSeverity", of_another_project, other_project),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r##"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'Critical', 'critical-' || $1::text, '#ff0000', 1)"##
        )))
        .bind(id)
        .bind(project)
        .execute(pool)
        .await?;
    }
    for (chosen, is_taken) in [
        (vec![incident_severity, alert_severity], true),
        (vec![], true),
        (vec![incident_severity, of_another_project], false),
        (vec![Uuid::new_v4()], false),
    ] {
        let chosen: Vec<String> = chosen.iter().map(Uuid::to_string).collect();
        let mut update = make_update_by(
            project_id,
            PgRow::from_iter([("onCallLimitExemptSeverityIds".to_string(), json!(chosen))]),
        );
        let checked =
            assert_severities_let_through_are_the_projects(&svc, project_table, &mut update).await;
        assert_eq!(checked.is_ok(), is_taken, "{chosen:?}");
    }

    // 7. check_numbers_start_above_highest
    sqlx::query(r#"UPDATE "Project" SET "incidentCounter" = 42 WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(pool)
        .await?;
    let mut upd_num_bad = make_update_by(
        project_id,
        PgRow::from_iter([("incidentNumbersStartAt".to_string(), json!(42))]),
    );
    assert!(
        check_numbers_start_above_highest(&svc, project_table, &mut upd_num_bad)
            .await
            .is_err()
    );
    let mut upd_num_ok = make_update_by(
        project_id,
        PgRow::from_iter([("incidentNumbersStartAt".to_string(), json!(43))]),
    );
    check_numbers_start_above_highest(&svc, project_table, &mut upd_num_ok).await?;

    // 8. check_security_case_ai_hold_priority
    let live_prio = Uuid::new_v4();
    let arch_prio = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $3, 'High', 'high', '#ff0000', 1, false), ($2, 1, $3, 'Old', 'old', '#888888', 2, true)"#,
    )
    .bind(live_prio)
    .bind(arch_prio)
    .bind(project_id)
    .execute(pool)
    .await?;
    let mut upd_prio_invalid = make_update_by(
        project_id,
        PgRow::from_iter([(
            "securityCaseAiHoldBelowPriorityId".to_string(),
            json!("not-a-uuid"),
        )]),
    );
    assert!(
        check_security_case_ai_hold_priority(&svc, project_table, &mut upd_prio_invalid)
            .await
            .is_err()
    );
    let mut upd_prio_missing = make_update_by(
        project_id,
        PgRow::from_iter([(
            "securityCaseAiHoldBelowPriorityId".to_string(),
            json!(Uuid::new_v4().to_string()),
        )]),
    );
    assert!(
        check_security_case_ai_hold_priority(&svc, project_table, &mut upd_prio_missing)
            .await
            .is_err()
    );
    let mut upd_prio_arch = make_update_by(
        project_id,
        PgRow::from_iter([(
            "securityCaseAiHoldBelowPriorityId".to_string(),
            json!(arch_prio.to_string()),
        )]),
    );
    assert!(
        check_security_case_ai_hold_priority(&svc, project_table, &mut upd_prio_arch)
            .await
            .is_err()
    );
    let mut upd_prio_ok = make_update_by(
        project_id,
        PgRow::from_iter([(
            "securityCaseAiHoldBelowPriorityId".to_string(),
            json!(live_prio.to_string()),
        )]),
    );
    check_security_case_ai_hold_priority(&svc, project_table, &mut upd_prio_ok).await?;

    // 9. assert_project_telemetry_retention_within_limit (root bypassed, GlobalConfig=30, patch/update)
    let over_default =
        PgRow::from_iter([("defaultTelemetryRetentionInDays".to_string(), json!(60))]);
    assert_project_telemetry_retention_within_limit(&svc, project_table, &over_default, None, true)
        .await?;
    assert!(assert_project_telemetry_retention_within_limit(
        &svc,
        project_table,
        &over_default,
        None,
        false
    )
    .await
    .is_err());
    let over_cfg = PgRow::from_iter([(
        "telemetryRetentionConfig".to_string(),
        json!({ "logs": { "default": 45 } }),
    )]);
    let mut upd_ret = make_update_by(project_id, over_cfg.clone());
    assert!(assert_project_telemetry_retention_within_limit(
        &svc,
        project_table,
        &over_cfg,
        Some(&mut upd_ret),
        false
    )
    .await
    .is_err());
    let ok_cfg = PgRow::from_iter([(
        "telemetryRetentionConfig".to_string(),
        json!({ "logs": { "default": 15 } }),
    )]);
    let mut upd_ret_ok = make_update_by(project_id, ok_cfg.clone());
    assert_project_telemetry_retention_within_limit(
        &svc,
        project_table,
        &ok_cfg,
        Some(&mut upd_ret_ok),
        false,
    )
    .await?;

    Ok(())
}

// ============================================================================
// 2. project_defaults/leave_project.rs + smallint "order" regression test
// ============================================================================

#[tokio::test]
async fn leave_project_respects_smallint_post_resolved_states_and_cleans_resources() -> TestResult {
    let (_db, pool_owned) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool_owned;
    let service = make_service(pool);
    let rosters = ScheduleRosterRefresherRelay::new();

    // Invalid UUIDs safely return 0
    assert_eq!(
        end_on_call_time_logs_for_team(pool, "bad", "bad", "bad").await,
        0
    );

    let project_id = insert_project(pool, "LeaveCo").await?;
    let user_id = insert_user(pool, "departing@leaveco.test", "Departing", false).await?;
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Ops', 'ops')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Incident states: Created(1), Resolved(2, isResolvedState=true), PostClosed(3, isResolvedState=false).
    // Regression check: PostClosed has order 3 > Resolved(2), so it is NOT open!
    let inc_open_state = Uuid::new_v4();
    let inc_resolved_state = Uuid::new_v4();
    let inc_post_closed_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $4, 'Created', 'created', '#ff0000', 1, true, false),
                  ($2, 1, $4, 'Resolved', 'resolved', '#00ff00', 2, false, true),
                  ($3, 1, $4, 'PostClosed', 'post-closed', '#0000ff', 3, false, false)"#,
    )
    .bind(inc_open_state)
    .bind(inc_resolved_state)
    .bind(inc_post_closed_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    let inc_open = Uuid::new_v4();
    let inc_post_closed = Uuid::new_v4();
    for (iid, state_id, num) in [
        (inc_open, inc_open_state, 1i32),
        (inc_post_closed, inc_post_closed_state, 2i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "declaredAt", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix")
               VALUES ($1, 1, $2, 'Inc', $7, now(), $3, $4, $5, $6)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(state_id)
        .bind(inc_sev)
        .bind(num)
        .bind(format!("INC-{num}"))
        .bind(format!("inc-{num}"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(iid)
        .bind(user_id)
        .execute(pool)
        .await?;
    }

    // Alert states: Created(1), Resolved(2), ArchivedAfter(3)
    let al_open_state = Uuid::new_v4();
    let al_res_state = Uuid::new_v4();
    let al_after_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $4, 'Created', '#ff0000', 1, true, false),
                  ($2, 1, $4, 'Resolved', '#00ff00', 2, false, true),
                  ($3, 1, $4, 'ClosedAfter', '#0000ff', 3, false, false)"#,
    )
    .bind(al_open_state)
    .bind(al_res_state)
    .bind(al_after_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    let al_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(al_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    let al_open = Uuid::new_v4();
    let al_after = Uuid::new_v4();
    for (aid, state_id, num) in [
        (al_open, al_open_state, 1i32),
        (al_after, al_after_state, 2i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
               VALUES ($1, 1, $2, 'Al', $3, $4, $5, $6)"#,
        )
        .bind(aid)
        .bind(project_id)
        .bind(state_id)
        .bind(al_sev)
        .bind(num)
        .bind(format!("ALT-{num}"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertOwnerUser" ("_id", "version", "projectId", "alertId", "userId")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(aid)
        .bind(user_id)
        .execute(pool)
        .await?;
    }

    // ScheduledMaintenance states: Scheduled(1), Ended(2), PostReview(3)
    let sm_open_state = Uuid::new_v4();
    let sm_ended_state = Uuid::new_v4();
    let sm_after_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isEndedState")
           VALUES ($1, 1, $4, 'Scheduled', 'scheduled', '#ffaa00', 1, true, false),
                  ($2, 1, $4, 'Ended', 'ended', '#00ff00', 2, false, true),
                  ($3, 1, $4, 'Reviewed', 'reviewed', '#0000ff', 3, false, false)"#,
    )
    .bind(sm_open_state)
    .bind(sm_ended_state)
    .bind(sm_after_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    let sm_open = Uuid::new_v4();
    let sm_after = Uuid::new_v4();
    for (sid, state_id, num) in [
        (sm_open, sm_open_state, 1i32),
        (sm_after, sm_after_state, 2i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix")
               VALUES ($1, 1, $2, 'Maint', $6, $3, now(), now() + interval '1 hour', $4, $5)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(state_id)
        .bind(num)
        .bind(format!("SM-{num}"))
        .bind(format!("sm-{num}"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceOwnerUser" ("_id", "version", "projectId", "scheduledMaintenanceId", "userId")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sid)
        .bind(user_id)
        .execute(pool)
        .await?;
    }

    // Personal notification + open on-call time log + calendar feeds (personal & shared)
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, 'departing@leaveco.test', true, '000000')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Pol', 'pol')"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("_id", "version", "projectId", "onCallDutyPolicyId", "userId", "teamId", "startsAt")
           VALUES ($1, 1, $2, $3, $4, $5, now() - interval '1 hour')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(policy_id)
    .bind(user_id)
    .bind(team_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallCalendarFeed" ("_id", "version", "projectId", "userId", "tokenHash", "isEnabled")
           VALUES ($1, 1, $2, $3, 'hash_personal', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    let shared_rotate_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectOnCallCalendarFeed" ("_id", "version", "projectId", "tokenHash", "isEnabled", "rotateWhenMemberLeaves")
           VALUES ($1, 1, $2, 'hash_shared', true, true)"#,
    )
    .bind(shared_rotate_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    // Run leave_project (user has 0 remaining accepted memberships)
    let person = LeftProject {
        user_id,
        project_id,
        had_joined: true,
        at: Utc::now(),
    };
    let left = StepsLeft::default();
    let report = leave_project(&service, &rosters, &person, &left).await;
    assert!(report.ran);
    assert!(!left.are_any());
    assert_eq!(report.ended_time_logs, 1);
    assert!(report.personal_feed_disabled);
    assert_eq!(report.rotated_shared_feeds, 1);
    assert!(report.removed_notification_rows >= 1);

    // Crucial regression assertions: open owners removed, post-resolved/post-ended owners PRESERVED!
    let inc_remaining: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "incidentId" FROM "IncidentOwnerUser" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(inc_remaining, vec![inc_post_closed]);

    let al_remaining: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "alertId" FROM "AlertOwnerUser" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(al_remaining, vec![al_after]);

    let sm_remaining: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "scheduledMaintenanceId" FROM "ScheduledMaintenanceOwnerUser" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(sm_remaining, vec![sm_after]);

    // When a user still has an accepted membership, leave_project does NOT run.
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    let report = leave_project(&service, &rosters, &person, &left).await;
    assert!(!report.ran && !left.are_any());

    Ok(())
}

// ============================================================================
// 3. billing_projects.rs — change_plan, extend_trial, adjust_balance,
//    admin_invoices, admin_void_invoice, delete_project
// ============================================================================

#[tokio::test]
async fn billing_projects_routes_cover_full_lifecycle() -> TestResult {
    let (_db, pool_owned) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool_owned;

    // Helper unit assertions
    assert_eq!(format_usd_amount_text(0), "0\u{00A0}USD");
    assert_eq!(format_usd_amount_text(-150), "-1.5\u{00A0}USD");
    assert_eq!(format_usd_amount_text(125_005), "1250.05\u{00A0}USD");
    assert!(matches!(
        billing_error_to_domain(BillingError::NotEnabled),
        ou_domain_core::DomainError::BadData(_)
    ));
    assert!(matches!(
        billing_error_to_domain(BillingError::BadData("x".into())),
        ou_domain_core::DomainError::BadData(_)
    ));
    assert!(matches!(
        billing_error_to_domain(BillingError::StripeApi {
            status: 400,
            message: "declined".into()
        }),
        ou_domain_core::DomainError::BadData(_)
    ));
    assert!(matches!(
        billing_error_to_domain(BillingError::StripeApi {
            status: 500,
            message: "down".into()
        }),
        ou_domain_core::DomainError::BadData(_)
    ));
    assert!(matches!(
        billing_error_to_domain(BillingError::Api("boom".into())),
        ou_domain_core::DomainError::Failed(_)
    ));

    let provider = Arc::new(MockBilling::default());
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));

    // Build PG-backed CoreDomainState with billing enabled, mock provider & hooks
    let master_id = insert_user(pool, "master@bill.test", "Master", true).await?;
    let owner_id = insert_user(pool, "owner@bill.test", "Owner", false).await?;
    let project_id = insert_project(pool, "BillProj").await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderPlanId" = 'plan_growth_m',
               "paymentProviderCustomerId" = 'cus_bill',
               "paymentProviderSubscriptionId" = 'sub_flat',
               "paymentProviderMeteredSubscriptionId" = 'sub_metered',
               "paymentProviderSubscriptionSeats" = 2,
               "smsOrCallCurrentBalanceInUSDCents" = 500,
               "aiCurrentBalanceInUSDCents" = 1000,
               "financeAccountingEmail" = 'fin@bill.test',
               "sendInvoicesByEmail" = true,
               "createdByUserId" = $2
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .bind(owner_id)
    .execute(pool)
    .await?;

    let mkt_project_id = insert_project(pool, "MktProj").await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderPlanId" = 'plan_growth_m',
               "billingMarketplace" = 'AwsMarketplace'
           WHERE "_id" = $1"#,
    )
    .bind(mkt_project_id)
    .execute(pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let master_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        is_master_admin: true,
        session_id: None,
        exp: None,
    })?;
    let owner_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    for uid in [master_id, owner_id] {
        auth.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string(), mkt_project_id.to_string()],
                global_permissions: Vec::new(),
            },
        );
        for pid in [project_id, mkt_project_id] {
            auth.set_user_tenant_permissions(
                uid.to_string(),
                pid.to_string(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow("ProjectOwner")],
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
            auth.add_project(ProjectAuthState {
                project_id: pid.to_string(),
                current_plan: Some(PlanType::Growth),
                is_subscription_unpaid: false,
                is_blocked: false,
                requires_sso: false,
            });
        }
    }

    let plans = SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,plan_growth_m,plan_growth_y,20,200,1,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,plan_scale_m,plan_scale_y,99,990,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_ENTERPRISE",
            "Enterprise,plan_ent_m,plan_ent_y,-1,-1,3,14",
        ),
    ]);
    let hooks = Arc::new(RecordingBillingHooks::default());
    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            billing_enabled: true,
            operator_slack: OperatorSlackWebhooks {
                on_deleted_project: Some("http://127.0.0.1:9/noop".to_string()),
                ..OperatorSlackWebhooks::default()
            },
            ..CoreDomainConfig::default()
        },
        auth,
        store,
    );
    state.subscription_plans = plans;
    state.cache = Some(cache.clone());
    state.project_billing_hooks = Some(hooks.clone());
    state.billing_provider = Some(provider.clone() as Arc<dyn BillingProvider>);
    let state = Arc::new(state);
    let app = build_router(state.clone());

    // 3a. Marketplace change_plan (custom pricing refused for non-master, same plan refused, valid plan calls hooks!)
    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{mkt_project_id}/change-plan"),
        &owner_tok,
        Some(&mkt_project_id.to_string()),
        Some(json!({ "data": { "paymentProviderPlanId": "plan_ent_m" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{mkt_project_id}/change-plan"),
        &owner_tok,
        Some(&mkt_project_id.to_string()),
        Some(json!({ "data": { "paymentProviderPlanId": "plan_growth_m" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{mkt_project_id}/change-plan"),
        &owner_tok,
        Some(&mkt_project_id.to_string()),
        Some(json!({ "data": { "paymentProviderPlanId": "plan_scale_m" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hooks.marketplace_changes.lock().len(), 1);
    // What people are owed for the change is written down with it, and nothing for those refused.
    let by_marketplace = json!([mkt_project_id, "plan_growth_m", "plan_scale_m"]);
    let owed = owed_notices(pool, PLAN_NOTICE_JOB).await?;
    assert_eq!(owed, std::slice::from_ref(&by_marketplace));

    // 3b. Card change_plan fallback path (BillingError::NotEnabled from change_plan_full) + bad endTrialAt on admin-change-plan
    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/admin-change-plan"),
        &master_tok,
        None,
        Some(json!({ "data": { "paymentProviderPlanId": "plan_scale_m", "endTrialAt": "not-a-date" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    provider.inner.lock().fallback_change_plan = true;
    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/admin-change-plan"),
        &master_tok,
        None,
        Some(json!({ "data": { "paymentProviderPlanId": "plan_scale_y" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let by_card = json!([project_id, "plan_growth_m", "plan_scale_y"]);
    let owed = owed_notices(pool, PLAN_NOTICE_JOB).await?;
    assert_eq!(owed, [by_marketplace, by_card]);

    // 3c. extend_trial with voidOpenInvoices=true (one voided, one failed to void, plus error cases)
    let now = Utc::now();
    provider.inner.lock().invoices = vec![
        Invoice {
            id: "in_open_ok".to_string(),
            customer_id: "cus_bill".to_string(),
            subscription_id: Some("sub_flat".to_string()),
            invoice_number: Some("INV-1".to_string()),
            invoice_date: now,
            amount: 2000,
            currency_code: "usd".to_string(),
            status: "open".to_string(),
            downloadable_link: "https://stripe.test/1".to_string(),
            payment_intent_id: None,
        },
        Invoice {
            id: "in_open_fail".to_string(),
            customer_id: "cus_bill".to_string(),
            subscription_id: Some("sub_metered".to_string()),
            invoice_number: Some("INV-2".to_string()),
            invoice_date: now - ChronoDuration::hours(1),
            amount: 500,
            currency_code: "usd".to_string(),
            status: "open".to_string(),
            downloadable_link: String::new(),
            payment_intent_id: None,
        },
        Invoice {
            id: "in_paid".to_string(),
            customer_id: "cus_bill".to_string(),
            subscription_id: None,
            invoice_number: None,
            invoice_date: now - ChronoDuration::hours(2),
            amount: 1000,
            currency_code: "usd".to_string(),
            status: "paid".to_string(),
            downloadable_link: String::new(),
            payment_intent_id: None,
        },
    ];
    provider
        .inner
        .lock()
        .void_fail_ids
        .insert("in_open_fail".to_string());

    let future = (now + ChronoDuration::days(10)).to_rfc3339();
    let past = (now - ChronoDuration::days(1)).to_rfc3339();
    for bad in [
        json!({ "data": { "trialEndsAt": past } }),
        json!({ "data": { "trialEndsAt": future, "voidOpenInvoices": "yes" } }),
    ] {
        let (st, _) = req_json(
            &app,
            Method::PUT,
            &format!("/project/{project_id}/extend-trial"),
            &master_tok,
            None,
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, body) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/extend-trial"),
        &master_tok,
        None,
        Some(json!({ "data": { "trialEndsAt": future, "voidOpenInvoices": true } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["voidedInvoiceIds"], json!(["in_open_ok"]));
    assert_eq!(
        body["failedToVoidInvoices"].as_array().map(Vec::len),
        Some(1)
    );

    // 3d. adjust_balance (Add, Deduct, Deduct-too-much, Set, AI & SmsOrCall, validation errors)
    for bad in [
        json!({ "data": { "balanceType": "Nope", "adjustmentType": "Add", "amountInUSD": 1, "reason": "r" } }),
        json!({ "data": { "balanceType": "AI", "adjustmentType": "Nope", "amountInUSD": 1, "reason": "r" } }),
        json!({ "data": { "balanceType": "AI", "adjustmentType": "Add", "amountInUSD": "", "reason": "r" } }),
        json!({ "data": { "balanceType": "AI", "adjustmentType": "Add", "amountInUSD": -1, "reason": "r" } }),
        json!({ "data": { "balanceType": "AI", "adjustmentType": "Add", "amountInUSD": 0, "reason": "r" } }),
        json!({ "data": { "balanceType": "AI", "adjustmentType": "Add", "amountInUSD": 100_000, "reason": "r" } }),
        json!({ "data": { "balanceType": "AI", "adjustmentType": "Add", "amountInUSD": 1, "reason": "   " } }),
        json!({ "data": { "balanceType": "AI", "adjustmentType": "Deduct", "amountInUSD": 999, "reason": "too much" } }),
    ] {
        let (st, _) = req_json(
            &app,
            Method::PUT,
            &format!("/project/{project_id}/adjust-balance"),
            &master_tok,
            None,
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, body) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/adjust-balance"),
        &master_tok,
        None,
        Some(json!({ "data": { "balanceType": "AI", "adjustmentType": "Add", "amountInUSD": "5.50", "reason": "credit" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["newBalanceInUSDCents"], json!(1550));
    let (st, body) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/adjust-balance"),
        &master_tok,
        None,
        Some(json!({ "data": { "balanceType": "AI", "adjustmentType": "Deduct", "amountInUSD": 5, "reason": "debit" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["newBalanceInUSDCents"], json!(1050));
    let (st, body) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/adjust-balance"),
        &master_tok,
        None,
        Some(json!({ "data": { "balanceType": "SmsOrCall", "adjustmentType": "Set", "amountInUSD": 0, "reason": "reset" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["newBalanceInUSDCents"], json!(0));

    // 3e. admin_invoices & admin_void_invoice
    let (st, inv_body) = req_json(
        &app,
        Method::GET,
        &format!("/project/{project_id}/admin-invoices"),
        &master_tok,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inv_body["invoices"].as_array().map(Vec::len), Some(3));
    assert_eq!(inv_body["invoices"][0]["billedFor"], json!("plan"));
    assert_eq!(inv_body["invoices"][1]["billedFor"], json!("usage"));

    // Invalid id / not found / paid status refused; valid open invoice voided
    for bad_id in ["bad-id!", "in_missing", "in_paid"] {
        let (st, _) = req_json(
            &app,
            Method::PUT,
            &format!("/project/{project_id}/admin-void-invoice"),
            &master_tok,
            None,
            Some(json!({ "data": { "paymentProviderInvoiceId": bad_id } })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/admin-void-invoice"),
        &master_tok,
        None,
        Some(json!({ "data": { "paymentProviderInvoiceId": "in_open_ok" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 3f. delete_project (tenant mismatch refused, valid cancels flat & metered subs + deletes)
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/project/{project_id}/delete-project"),
        &owner_tok,
        Some(&mkt_project_id.to_string()),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/project/{project_id}/delete-project"),
        &owner_tok,
        Some(&project_id.to_string()),
        Some(json!({ "data": { "deletionReason": "Closing test account" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let cancelled = provider.inner.lock().cancelled_subs.clone();
    assert!(cancelled.contains(&"sub_flat".to_string()));
    assert!(cancelled.contains(&"sub_metered".to_string()));

    Ok(())
}

// ============================================================================
// 4. projects/companion.rs, projects/names_impact.rs, projects/team_members.rs
// ============================================================================

#[tokio::test]
async fn projects_companion_names_impact_and_team_members_routes_work_end_to_end() -> TestResult {
    let (_db, pool_owned) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool_owned;

    let owner_id = insert_user(pool, "owner@proj.test", "Alice Owner", false).await?;
    let member_id = insert_user(pool, "bob@proj.test", "Bob Member", false).await?;
    let other_id = insert_user(pool, "carol@proj.test", "Carol Outside", false).await?;
    let project_id = insert_project(pool, "CompProj").await?;

    let team_a = Uuid::new_v4();
    let team_b = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $3, 'Shared Name', 'shared-1'), ($2, 1, $3, 'shared   name', 'shared-2')"#,
    )
    .bind(team_a)
    .bind(team_b)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail")
           VALUES ($1, 1, $4, $5, $6, true, 'Alice Owner', 'owner@proj.test'),
                  ($2, 1, $4, $5, $7, false, 'Bob Pending', 'bob@proj.test'),
                  ($3, 1, $4, $8, $6, true, 'Alice Owner', 'owner@proj.test')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_a)
    .bind(owner_id)
    .bind(member_id)
    .bind(team_b)
    .execute(pool)
    .await?;
    // Two monitors with duplicate names for shared-names / unique-names checks
    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(pool)
    .await?;
    let mon_1 = Uuid::new_v4();
    let mon_2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $3, 'API Check', 'api-1', 'Manual', $4), ($2, 1, $3, 'api   check', 'api-2', 'Manual', $4)"#,
    )
    .bind(mon_1)
    .bind(mon_2)
    .bind(project_id)
    .bind(mon_status)
    .execute(pool)
    .await?;
    // GlobalConfig with suggestServerAccountsWhenInviting=true
    sqlx::query(r#"UPDATE "GlobalConfig" SET "suggestServerAccountsWhenInviting" = true"#)
        .execute(pool)
        .await?;
    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(pool)
        .await?;

    let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let owner_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    auth.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: Vec::new(),
        },
    );
    auth.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });

    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let start_ms = u64::try_from(Utc::now().timestamp_millis().max(0)).unwrap_or(1_767_225_600_000);
    let impact_clock = Arc::new(ManualClock::new(start_ms));
    let impact_cache = Arc::new(LocalCacheBackend::new(100));
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        auth.clone(),
        store,
    );
    state.clock = impact_clock.clone();
    state.cache = Some(impact_cache.clone());
    state.server_products_env = "monitors,logs,traces,metrics,profiles".to_string();
    let app = build_router(Arc::new(state));
    let pid_str = project_id.to_string();

    // project-can-send (self-hosted)
    let (st, body) = req_json(
        &app,
        Method::GET,
        "/project-can-send",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(body.get("email").is_some());

    // project-products visibility: every preset, hidden, products batch, single product, showAll, and refusals
    for preset in [
        "uptime-and-status-pages",
        "incident-and-on-call",
        "full-stack-observability",
        "infrastructure-and-cloud",
        "security-and-data",
        "everything",
    ] {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/project-products/visibility",
            &owner_tok,
            Some(&pid_str),
            Some(json!({ "preset": preset })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "preset {preset}");
    }
    for bad in [
        json!({ "preset": "nope" }),
        json!({ "hidden": "not-array" }),
        json!({ "hidden": ["unknown-key"] }),
        json!({ "hidden": ["settings"] }),
        json!({ "products": [], "isShown": false }),
        json!({ "products": ["logs"], "isShown": "yes" }),
        json!({ "products": ["settings"], "isShown": false }),
        json!({ "products": ["iot"], "isShown": true }),
        json!({ "product": "unknown", "isShown": true }),
        json!({ "product": "logs", "isShown": "nope" }),
        json!({ "product": "settings", "isShown": false }),
        json!({ "product": "iot", "isShown": true }),
    ] {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/project-products/visibility",
            &owner_tok,
            Some(&pid_str),
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    for good in [
        json!({ "hidden": ["logs"] }),
        json!({ "products": ["traces", "metrics"], "isShown": false }),
        json!({ "products": ["traces"], "isShown": true }),
        json!({ "product": "profiles", "isShown": false }),
        json!({ "product": "profiles", "isShown": true }),
        json!({ "showAll": true }),
    ] {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/project-products/visibility",
            &owner_tok,
            Some(&pid_str),
            Some(good),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }

    // project-products/pins (valid, >5 refused, off-on-server refused, non-array refused)
    for bad in [
        json!({ "pinned": "bad" }),
        json!({ "pinned": ["nope"] }),
        json!({ "pinned": ["monitors", "incidents", "alerts", "logs", "metrics", "traces"] }),
        json!({ "pinned": ["iot"] }),
    ] {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/project-products/pins",
            &owner_tok,
            Some(&pid_str),
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, pins_body) = req_json(
        &app,
        Method::POST,
        "/project-products/pins",
        &owner_tok,
        Some(&pid_str),
        Some(json!({ "pinned": ["monitors", "monitors", "logs"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pins_body["pinned"], json!(["monitors", "logs"]));

    // project-sso & project-oidc public listing
    let (st, sso_body) = req_json(
        &app,
        Method::POST,
        &format!("/project-sso/{project_id}/sso-list"),
        &owner_tok,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sso_body["count"], json!(0));
    let (st, oidc_body) = req_json(
        &app,
        Method::POST,
        &format!("/project-oidc/{project_id}/oidc-list"),
        &owner_tok,
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(oidc_body["count"], json!(0));

    // member-onboarding config validation + complete + defer
    for bad in [
        json!({ "phoneStepMode": "invalid" }),
        json!({ "customInstructionsTitle": "<b>bad</b>" }),
        json!({ "customInstructionsTitle": "a".repeat(121) }),
        json!({ "customInstructionsTitle": "bad\x01ctrl" }),
        json!({ "customInstructionsMarkdown": "<script>alert(1)</script>" }),
        json!({ "customInstructionsMarkdown": "[click](javascript:alert(1))" }),
        json!({ "customInstructionsMarkdown": "[ref]: ftp://bad.example" }),
        json!({ "customInstructionsStepMode": "required", "customInstructionsMarkdown": "" }),
    ] {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/member-onboarding/config",
            &owner_tok,
            Some(&pid_str),
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/member-onboarding/config",
        &owner_tok,
        Some(&pid_str),
        Some(json!({
            "openForNewMembersOnJoin": true,
            "phoneStepMode": "required",
            "workspaceStepMode": "optional",
            "testPageStepMode": "off",
            "customInstructionsStepMode": "required",
            "customInstructionsTitle": "Welcome aboard",
            "customInstructionsMarkdown": "Read [our runbook](https://example.org/docs) and <https://example.org>."
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, ob) = req_json(
        &app,
        Method::POST,
        "/member-onboarding/defer",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(ob["userState"]["deferredAt"].is_string());
    let (st, ob) = req_json(
        &app,
        Method::POST,
        "/member-onboarding/complete",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(ob["userState"]["completedAt"].is_string());

    // shared-names, unique-names/check, unique-names/duplicates, project-server-impact
    for kind in [
        "team",
        "label",
        "on-call-policy",
        "on-call-schedule",
        "Monitor",
    ] {
        let (st, body) = req_json(
            &app,
            Method::GET,
            &format!("/shared-names/{kind}"),
            &owner_tok,
            Some(&pid_str),
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "shared-names/{kind}");
        if kind == "team" || kind == "Monitor" {
            assert_eq!(body["groups"].as_array().map(Vec::len), Some(1));
        }
    }
    let (st, _) = req_json(
        &app,
        Method::GET,
        "/shared-names/unknown-kind",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, chk) = req_json(
        &app,
        Method::GET,
        &format!("/unique-names/check?tableName=Monitor&name=api%20check&exceptId={mon_1}"),
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(chk["isRequired"], json!(true));
    assert_eq!(chk["takenBy"]["id"], json!(mon_2.to_string()));
    let (st, chk_always) = req_json(
        &app,
        Method::GET,
        "/unique-names/check?tableName=Dashboard&name=main%20board",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(chk_always["isRequired"], json!(true));
    assert!(chk_always["takenBy"].is_null());
    let (st, chk_empty) = req_json(
        &app,
        Method::GET,
        "/unique-names/check?tableName=Monitor&name=%20%20",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(chk_empty["takenBy"].is_null());
    let (st, _) = req_json(
        &app,
        Method::GET,
        "/unique-names/check?tableName=NoSuchModel&name=abc",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, dups) = req_json(
        &app,
        Method::GET,
        "/unique-names/duplicates",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dups["requireUniqueNames"], json!(true));
    assert!(!dups["kinds"].as_array().map(Vec::is_empty).unwrap_or(true));

    let (st, impact) = req_json(
        &app,
        Method::GET,
        "/project-server-impact",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(impact["telemetryDelayed"].is_null());
    assert!(impact["notificationsDelayed"].is_null());
    assert!(impact["monitorsCheckedLate"].is_null());

    // Seed real open InstanceHealthFindingPeriod rows + live ClickHouse insert backpressure
    // in cache; verify 5-second TTL caching, real degraded timestamps, and recovery.
    let now_dt = DateTime::from_timestamp_millis(i64::try_from(start_ms).unwrap_or(0))
        .ok_or("valid start_ms")?;
    let notif_opened = now_dt - ChronoDuration::minutes(7);
    let mon_opened = now_dt - ChronoDuration::minutes(3);
    let seen_at = now_dt - ChronoDuration::minutes(1);
    for (finding_key, finding_id, opened_at) in [
        (
            "queue-backlog-WorkerCritical",
            "queue-backlog",
            notif_opened,
        ),
        ("queue-backlog-MonitorIngest", "queue-backlog", mon_opened),
    ] {
        let finding = json!({ "id": finding_key, "level": "fix" });
        sqlx::query(
            r#"INSERT INTO "InstanceHealthFindingPeriod"
               ("_id", "version", "findingKey", "findingId", "level", "lastLevel",
                "openedAt", "lastSeenAt", "checkCount", "worstFinding", "lastFinding")
               VALUES ($1, 1, $2, $3, 'fix', 'fix', $4, $5, 2, $6, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(finding_key)
        .bind(finding_id)
        .bind(opened_at)
        .bind(seen_at)
        .bind(&finding)
        .execute(pool)
        .await?;
    }
    impact_cache
        .set(
            INSERT_BACKPRESSURE_KEY,
            "1".to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;
    // Before 5s TTL expires, cached healthy result is served.
    impact_clock.advance_ms(2_000);
    let (st, cached_impact) = req_json(
        &app,
        Method::GET,
        "/project-server-impact",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(cached_impact["telemetryDelayed"].is_null());
    assert!(cached_impact["notificationsDelayed"].is_null());
    assert!(cached_impact["monitorsCheckedLate"].is_null());

    // After 5s TTL expires, all three degraded areas report exact ISO-8601 `since` timestamps.
    impact_clock.advance_ms(4_000);
    let after_ttl_dt =
        DateTime::from_timestamp_millis(i64::try_from(start_ms.saturating_add(6_000)).unwrap_or(0))
            .ok_or("valid after_ttl")?;
    let fmt_iso = |dt: DateTime<Utc>| dt.to_rfc3339_opts(SecondsFormat::Millis, true);
    let (st, degraded_impact) = req_json(
        &app,
        Method::GET,
        "/project-server-impact",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "degraded impact: {degraded_impact}");
    assert_eq!(
        degraded_impact["telemetryDelayed"]["since"],
        fmt_iso(after_ttl_dt)
    );
    assert_eq!(
        degraded_impact["notificationsDelayed"]["since"],
        fmt_iso(notif_opened)
    );
    assert_eq!(
        degraded_impact["monitorsCheckedLate"]["since"],
        fmt_iso(mon_opened)
    );

    // Clear backpressure + close periods + expire TTL -> returns all null again.
    impact_cache.delete(INSERT_BACKPRESSURE_KEY).await?;
    sqlx::query(r#"UPDATE "InstanceHealthFindingPeriod" SET "closedAt" = NOW()"#)
        .execute(pool)
        .await?;
    impact_clock.advance_ms(6_000);
    let (st, cleared_impact) = req_json(
        &app,
        Method::GET,
        "/project-server-impact",
        &owner_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "cleared impact: {cleared_impact}");
    assert!(cleared_impact["telemetryDelayed"].is_null());
    assert!(cleared_impact["notificationsDelayed"].is_null());
    assert!(cleared_impact["monitorsCheckedLate"].is_null());

    // team-member/search-members (PG) & invite-suggestions (PG + server accounts)
    let (st, search) = req_json(
        &app,
        Method::POST,
        "/team-member/search-members",
        &owner_tok,
        Some(&pid_str),
        Some(json!({ "text": "al" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(search["members"].as_array().map(Vec::len), Some(1));

    let (st, _) = req_json(
        &app,
        Method::POST,
        "/team-member/search-members",
        &owner_tok,
        Some(&pid_str),
        Some(json!({ "text": "a" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Search pending invitee + server account suggestion (other_id / carol@proj.test)
    let (st, sug) = req_json(
        &app,
        Method::POST,
        "/team-member/invite-suggestions",
        &owner_tok,
        Some(&pid_str),
        Some(json!({ "text": "proj.test", "teamId": team_a.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let people = sug["people"].as_array().ok_or("people array")?;
    assert!(people
        .iter()
        .any(|p| p["userId"] == json!(other_id.to_string())
            && p["standing"] == json!("NotInProject")));
    assert!(people.iter().any(
        |p| p["userId"] == json!(owner_id.to_string()) && p["standing"] == json!("InThisTeam")
    ));
    assert!(people
        .iter()
        .any(|p| p["userId"] == json!(member_id.to_string())
            && p["standing"] == json!("InvitedToThisTeam")));

    // In-memory store branch for search_members and project_can_send (billing_enabled=true)
    let mem_store = Arc::new(InMemoryCoreStore::new());
    let mem_pid = Uuid::new_v4().to_string();
    mem_store.insert_project(ProjectRecord::new(mem_pid.clone(), "MemProj"));
    mem_store.insert_user(UserRecord::new(
        owner_id.to_string(),
        "owner@proj.test",
        "Alice Owner",
    ));
    mem_store.insert_team_member(TeamMemberRecord {
        id: Uuid::new_v4().to_string(),
        project_id: mem_pid.clone(),
        team_id: team_a.to_string(),
        user_id: Some(owner_id.to_string()),
        name: "Alice Owner".to_string(),
        email: "owner@proj.test".to_string(),
        has_accepted_invitation: true,
        has_signed_up: true,
        invitation_email_sent: false,
        invitation_token: String::new(),
    });
    auth.set_user_tenant_permissions(
        owner_id.to_string(),
        mem_pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.add_project(ProjectAuthState {
        project_id: mem_pid.clone(),
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    let mem_app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            billing_enabled: true,
            ..CoreDomainConfig::default()
        },
        auth,
        mem_store,
    )));
    let (st, mem_send) = req_json(
        &mem_app,
        Method::GET,
        "/project-can-send",
        &owner_tok,
        Some(&mem_pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        mem_send,
        json!({ "email": true, "sms": true, "call": true })
    );
    let (st, mem_search) = req_json(
        &mem_app,
        Method::POST,
        "/team-member/search-members",
        &owner_tok,
        Some(&mem_pid),
        Some(json!({ "text": "alice" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mem_search["members"].as_array().map(Vec::len), Some(1));

    Ok(())
}

#[derive(Debug)]
struct StubGitHubClient {
    installations: Mutex<Vec<GitHubUserInstallation>>,
    repos: Mutex<Vec<GitHubInstallationRepository>>,
    fail_repos: AtomicBool,
    controls: AtomicBool,
}

impl StubGitHubClient {
    fn new() -> Self {
        Self {
            installations: Mutex::new(vec![
                GitHubUserInstallation {
                    installation_id: "90001".to_string(),
                    account_login: "acme-org".to_string(),
                    account_type: "Organization".to_string(),
                },
                GitHubUserInstallation {
                    installation_id: "90002".to_string(),
                    account_login: "acme-labs".to_string(),
                    account_type: "Organization".to_string(),
                },
            ]),
            repos: Mutex::new(vec![GitHubInstallationRepository {
                external_id: None,
                organization_name: "acme-org".to_string(),
                repository_name: "service-api".to_string(),
                full_name: "acme-org/service-api".to_string(),
                description: None,
                default_branch: "main".to_string(),
                html_url: "https://github.com/acme-org/service-api".to_string(),
            }]),
            fail_repos: AtomicBool::new(false),
            controls: AtomicBool::new(true),
        }
    }
}

#[async_trait]
impl GitHubClient for StubGitHubClient {
    async fn list_installations_for_oauth_code(
        &self,
        _oauth_code: &str,
    ) -> Result<Vec<GitHubUserInstallation>, DomainError> {
        Ok(self.installations.lock().clone())
    }

    async fn verify_user_controls_installation(
        &self,
        _oauth_code: &str,
        _installation_id: &str,
    ) -> Result<bool, DomainError> {
        Ok(self.controls.load(Ordering::SeqCst))
    }

    async fn list_installation_repositories(
        &self,
        _installation_id: &str,
    ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
        if self.fail_repos.load(Ordering::SeqCst) {
            return Err(DomainError::Internal("github api down".to_string()));
        }
        Ok(self.repos.lock().clone())
    }
}

struct StubCodeWebhookHandler {
    slug: Option<String>,
    fail_next: AtomicBool,
    github_calls: AtomicUsize,
    code_host_calls: AtomicUsize,
}

impl StubCodeWebhookHandler {
    fn new(slug: Option<&str>) -> Self {
        Self {
            slug: slug.map(str::to_string),
            fail_next: AtomicBool::new(false),
            github_calls: AtomicUsize::new(0),
            code_host_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl CodeWebhookHandler for StubCodeWebhookHandler {
    async fn github_app_slug(&self) -> Option<String> {
        self.slug.clone()
    }

    async fn handle_github_event(
        &self,
        event: &str,
        _delivery_id: Option<&str>,
        _payload: &Value,
    ) -> Result<GitHubWebhookHandlingResult, DomainError> {
        self.github_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(DomainError::Internal(format!("transient {event} error")));
        }
        Ok(GitHubWebhookHandlingResult::handled("code-handled", None))
    }

    async fn handle_code_host_event(
        &self,
        delivery: VerifiedCodeHostDelivery<'_>,
    ) -> Result<GitHubWebhookHandlingResult, DomainError> {
        self.code_host_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(DomainError::Internal(format!(
                "transient {} error",
                delivery.event
            )));
        }
        Ok(GitHubWebhookHandlingResult::handled("code-host-ok", None))
    }
}

fn sign_github_body(secret: &str, body: &[u8]) -> TestResult<String> {
    let hex = compute_code_host_hmac_sha256(body, secret).ok_or("hmac failed")?;
    Ok(format!("sha256={hex}"))
}

#[tokio::test]
async fn github_webhooks_oauth_and_code_hosts_cover_full_lifecycle() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let pool = &pool;

    let owner_id = insert_user(pool, "gh-owner@acme.test", "GH Owner", false).await?;
    let project_id = insert_project(pool, "GitHub Audit Proj").await?;
    let pid_str = project_id.to_string();

    let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let owner_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    auth.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![pid_str.clone()],
            global_permissions: Vec::new(),
        },
    );
    auth.set_user_tenant_permissions(
        owner_id.to_string(),
        pid_str.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });

    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let gh_client = Arc::new(StubGitHubClient::new());
    let code_handler = Arc::new(StubCodeWebhookHandler::new(Some("oneuptime-app")));
    let local_cache = Arc::new(LocalCacheBackend::new(10_000));

    let webhook_secret = "gh-webhook-secret-audit";
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            github_webhook_secret: Some(webhook_secret.to_string()),
            host: "app.oneuptime.test".to_string(),
            ..CoreDomainConfig::default()
        },
        auth.clone(),
        store.clone(),
    );
    state.github_client = gh_client.clone();
    state.code_webhooks = Some(code_handler.clone());
    state.cache = Some(local_cache.clone());
    state.atomic_cache = Some(local_cache.clone());
    state.clickhouse = Some(Arc::new(clickhouse));
    state.github_app = GitHubAppConfig {
        app_id: Some("12345".to_string()),
        app_name: Some("OneUptime Audit App".to_string()),
        client_id: Some("Iv1.auditclient".to_string()),
        client_secret: Some("audit-client-secret".to_string()),
        private_key: None,
    };

    // 1. OAuth start URLs + browser binding cookie + callback flows
    let mut auth_hdrs = HeaderMap::new();
    auth_hdrs.insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {owner_tok}"))?,
    );
    auth_hdrs.insert(HEADER_PROJECT_ID, HeaderValue::from_str(&pid_str)?);

    let install_resp = handle_install_url(&state, &auth_hdrs, HashMap::new()).await?;
    assert_eq!(install_resp.status(), StatusCode::OK);
    let set_cookie = install_resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .ok_or("missing set-cookie")?
        .to_string();
    let cookie_pair = set_cookie
        .split(';')
        .next()
        .ok_or("cookie pair")?
        .to_string();
    let install_bytes = install_resp.into_body().collect().await?.to_bytes();
    let install_json: Value = serde_json::from_slice(&install_bytes)?;
    let install_url = install_json["installUrl"].as_str().ok_or("installUrl")?;
    assert!(install_url.contains("oneuptime-app"));
    let install_state = url::Url::parse(install_url)?
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .ok_or("state param")?;

    let existing_resp = handle_connect_existing_url(&state, &auth_hdrs, HashMap::new()).await?;
    assert_eq!(existing_resp.status(), StatusCode::OK);
    let existing_bytes = existing_resp.into_body().collect().await?.to_bytes();
    let existing_json: Value = serde_json::from_slice(&existing_bytes)?;
    let existing_url = existing_json["authorizeUrl"]
        .as_str()
        .ok_or("authorizeUrl")?;
    let existing_state = url::Url::parse(existing_url)?
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .ok_or("existing state")?;

    // Provider-initiated callbacks without state
    let r_upd = handle_auth_callback(
        &state,
        &HeaderMap::new(),
        HashMap::from([("setup_action".to_string(), "update".to_string())]),
    )
    .await;
    assert_eq!(r_upd.status(), StatusCode::FOUND);
    let r_inst = handle_auth_callback(
        &state,
        &HeaderMap::new(),
        HashMap::from([("setup_action".to_string(), "install".to_string())]),
    )
    .await;
    assert_eq!(r_inst.status(), StatusCode::FOUND);
    assert!(r_inst
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .contains("github-installed"));

    // Invalid state -> link-invalid redirect
    let r_bad = handle_auth_callback(
        &state,
        &HeaderMap::new(),
        HashMap::from([("state".to_string(), "not-a-valid-token".to_string())]),
    )
    .await;
    assert_eq!(r_bad.status(), StatusCode::FOUND);

    // Valid connect-existing callback with 2 installations -> creates choice state
    let mut cb_hdrs = HeaderMap::new();
    cb_hdrs.insert("cookie", HeaderValue::from_str(&cookie_pair)?);
    // Notice existing_resp minted its own browser cookie if not sent; pass cookie_pair to create_oauth_state
    let mut auth_with_cookie = auth_hdrs.clone();
    auth_with_cookie.insert("cookie", HeaderValue::from_str(&cookie_pair)?);
    let existing_resp2 =
        handle_connect_existing_url(&state, &auth_with_cookie, HashMap::new()).await?;
    let existing_bytes2 = existing_resp2.into_body().collect().await?.to_bytes();
    let existing_json2: Value = serde_json::from_slice(&existing_bytes2)?;
    let existing_state2 = url::Url::parse(existing_json2["authorizeUrl"].as_str().ok_or("url")?)?
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .ok_or("state2")?;
    let _ = existing_state;

    let r_choose = handle_auth_callback(
        &state,
        &cb_hdrs,
        HashMap::from([
            ("state".to_string(), existing_state2),
            ("code".to_string(), "oauth-code-multi".to_string()),
        ]),
    )
    .await;
    assert_eq!(r_choose.status(), StatusCode::FOUND);
    let choose_loc = r_choose
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or("choose loc")?;
    let choice_token = url::Url::parse(choose_loc)?
        .query_pairs()
        .find(|(k, _)| k == "github_installations")
        .map(|(_, v)| v.into_owned())
        .ok_or("choice token")?;

    // Peek choices with matching browser binding cookie
    let choices = handle_installation_choices(
        &state,
        &auth_with_cookie,
        HashMap::from([("choice".to_string(), choice_token.clone())]),
    )
    .await?;
    assert_eq!(choices.0["installations"].as_array().map(Vec::len), Some(2));
    // Expired / wrong cookie refused
    assert!(handle_installation_choices(
        &state,
        &auth_hdrs,
        HashMap::from([("choice".to_string(), choice_token)]),
    )
    .await
    .is_err());

    // Valid install callback -> connects installation 90001 and imports acme-org/service-api!
    let r_ok = handle_auth_callback(
        &state,
        &cb_hdrs,
        HashMap::from([
            ("state".to_string(), install_state),
            ("installation_id".to_string(), "90001".to_string()),
            ("code".to_string(), "oauth-code-1".to_string()),
        ]),
    )
    .await;
    assert_eq!(r_ok.status(), StatusCode::FOUND);
    let ok_loc = r_ok
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(
        !ok_loc.contains("error="),
        "unexpected error redirect: {ok_loc}"
    );

    // Verify bind + repo import wrote to PG!
    let repo_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "CodeRepository" WHERE "projectId" = $1 AND "organizationName" = 'acme-org' AND "repositoryName" = 'service-api'"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(repo_count, 1);

    // 2. GitHub webhooks: signature errors, installation.created (payload & API fallback + error),
    //    installation_repositories added/removed, deployment_status, release, interactive code event
    assert!(
        handle_github_webhook(&state, &HeaderMap::new(), Bytes::from_static(b"{}"))
            .await
            .is_err()
    );
    let mut bad_sig_hdrs = HeaderMap::new();
    bad_sig_hdrs.insert(
        "x-hub-signature-256",
        HeaderValue::from_static("sha256=deadbeef"),
    );
    assert!(
        handle_github_webhook(&state, &bad_sig_hdrs, Bytes::from_static(b"{}"))
            .await
            .is_err()
    );

    let send_gh =
        |event: &str, delivery: &str, body_val: Value| -> TestResult<(HeaderMap, Bytes)> {
            let bytes = Bytes::from(serde_json::to_vec(&body_val)?);
            let sig = sign_github_body(webhook_secret, &bytes)?;
            let mut h = HeaderMap::new();
            h.insert("x-hub-signature-256", HeaderValue::from_str(&sig)?);
            h.insert("x-github-event", HeaderValue::from_str(event)?);
            h.insert("x-github-delivery", HeaderValue::from_str(delivery)?);
            Ok((h, bytes))
        };

    // installation.created with payload repos
    let (h, b) = send_gh(
        "installation",
        "del-inst-1",
        json!({
            "action": "created",
            "installation": { "id": 90001 },
            "repositories": [
                { "full_name": "acme-org/web-ui", "default_branch": "main" },
                { "full_name": "invalid-no-slash" }
            ]
        }),
    )?;
    let _ = handle_github_webhook(&state, &h, b).await?;

    // installation.created without payload repos -> falls back to github_client (both ok and err)
    let (h, b) = send_gh(
        "installation",
        "del-inst-2",
        json!({ "action": "created", "installation": { "id": "90001" } }),
    )?;
    let _ = handle_github_webhook(&state, &h, b).await?;
    gh_client.fail_repos.store(true, Ordering::SeqCst);
    let (h, b) = send_gh(
        "installation",
        "del-inst-3",
        json!({ "action": "created", "installation": { "id": 90001 } }),
    )?;
    let _ = handle_github_webhook(&state, &h, b).await?;
    gh_client.fail_repos.store(false, Ordering::SeqCst);

    // installation_repositories added & removed
    let (h, b) = send_gh(
        "installation_repositories",
        "del-ir-1",
        json!({
            "action": "added",
            "installation": { "id": 90001 },
            "repositories_added": [{ "full_name": "acme-org/worker-rs", "default_branch": "main" }]
        }),
    )?;
    let _ = handle_github_webhook(&state, &h, b).await?;
    let (h, b) = send_gh(
        "installation_repositories",
        "del-ir-2",
        json!({
            "action": "removed",
            "installation": { "id": 90001 },
            "repositories_removed": [{ "full_name": "acme-org/worker-rs" }]
        }),
    )?;
    let _ = handle_github_webhook(&state, &h, b).await?;

    // deployment_status: non-actionable, unresolvable, disconnected, connected + CH write, duplicate
    let ds_not_act = handle_interactive_webhook_event(
        &state,
        "deployment_status",
        Some("ds-non-act"),
        &json!({ "action": "edited" }),
    )
    .await?;
    assert_eq!(ds_not_act.outcome, "deployment-status-not-actionable");

    let ds_unres = handle_interactive_webhook_event(
        &state,
        "deployment_status",
        Some("ds-unres"),
        &json!({
            "action": "created",
            "deployment": { "id": 10, "environment": "prod", "sha": "abc1234", "ref": "main" },
            "deployment_status": { "id": 501, "state": "success", "environment": "prod" }
        }),
    )
    .await?;
    assert_eq!(ds_unres.outcome, "unresolvable-context");

    let ds_disconn = handle_interactive_webhook_event(
        &state,
        "deployment_status",
        Some("ds-disconn"),
        &json!({
            "action": "created",
            "installation": { "id": 99999 },
            "repository": { "full_name": "other/missing" },
            "deployment": { "id": 10, "environment": "prod", "sha": "abc1234", "ref": "main" },
            "deployment_status": { "id": 502, "state": "success", "environment": "prod" }
        }),
    )
    .await?;
    assert_eq!(ds_disconn.outcome, "repository-not-connected");

    let ds_valid_payload = json!({
        "action": "created",
        "installation": { "id": 90001 },
        "repository": { "owner": { "login": "acme-org" }, "name": "service-api" },
        "deployment": { "id": 11, "environment": "production", "sha": "deadbeef1234", "ref": "main" },
        "deployment_status": { "id": 503, "state": "success", "environment": "production", "description": "Deployed v2" }
    });
    let ds_ok = handle_interactive_webhook_event(
        &state,
        "deployment_status",
        Some("ds-ok-1"),
        &ds_valid_payload,
    )
    .await?;
    assert!(ds_ok.handled);
    assert_eq!(ds_ok.outcome, "deployment-status-recorded");
    // Duplicate delivery ID
    let ds_dup_del = handle_interactive_webhook_event(
        &state,
        "deployment_status",
        Some("ds-ok-1"),
        &ds_valid_payload,
    )
    .await?;
    assert_eq!(ds_dup_del.outcome, "duplicate-delivery");
    // New delivery ID, same deployment_status.id -> duplicate-deployment-status
    let ds_dup_id = handle_interactive_webhook_event(
        &state,
        "deployment_status",
        Some("ds-ok-2"),
        &ds_valid_payload,
    )
    .await?;
    assert_eq!(ds_dup_id.outcome, "duplicate-deployment-status");

    // release: non-actionable, unresolvable, disconnected, connected + CH write, duplicate
    let rel_non = handle_interactive_webhook_event(
        &state,
        "release",
        Some("rel-non"),
        &json!({ "action": "created" }),
    )
    .await?;
    assert_eq!(rel_non.outcome, "release-not-actionable");

    let rel_unres = handle_interactive_webhook_event(
        &state,
        "release",
        Some("rel-unres"),
        &json!({
            "action": "published",
            "release": { "id": 801, "tag_name": "v1.0.0", "name": "v1.0.0", "draft": false }
        }),
    )
    .await?;
    assert_eq!(rel_unres.outcome, "unresolvable-context");

    let rel_disconn = handle_interactive_webhook_event(
        &state,
        "release",
        Some("rel-disconn"),
        &json!({
            "action": "published",
            "installation": { "id": 99999 },
            "repository": { "full_name": "nope/nope" },
            "release": { "id": 802, "tag_name": "v1.0.0", "name": "v1.0.0", "draft": false }
        }),
    )
    .await?;
    assert_eq!(rel_disconn.outcome, "repository-not-connected");

    let rel_payload = json!({
        "action": "published",
        "installation": { "id": 90001 },
        "repository": { "full_name": "acme-org/service-api" },
        "release": { "id": 803, "tag_name": "v2.0.0", "name": "Release 2.0", "draft": false, "prerelease": false }
    });
    let rel_ok =
        handle_interactive_webhook_event(&state, "release", Some("rel-ok-1"), &rel_payload).await?;
    assert!(rel_ok.handled);
    assert_eq!(rel_ok.outcome, "release-recorded");
    let rel_dup =
        handle_interactive_webhook_event(&state, "release", Some("rel-ok-2"), &rel_payload).await?;
    assert_eq!(rel_dup.outcome, "duplicate-release");

    // Interactive event delegated to CodeWebhookHandler: error releases fence so redelivery succeeds!
    code_handler.fail_next.store(true, Ordering::SeqCst);
    let ic_err = handle_interactive_webhook_event(
        &state,
        "issue_comment",
        Some("ic-retry-1"),
        &json!({ "action": "created" }),
    )
    .await;
    assert!(
        matches!(ic_err, Err(DomainError::ServiceUnavailable(_))),
        "{ic_err:?}"
    );
    let ic_ok = handle_interactive_webhook_event(
        &state,
        "issue_comment",
        Some("ic-retry-1"),
        &json!({ "action": "created" }),
    )
    .await?;
    assert!(ic_ok.handled);
    assert_eq!(ic_ok.outcome, "code-handled");
    assert_eq!(code_handler.github_calls.load(Ordering::SeqCst), 2);

    // Non-interactive event
    let non_int =
        handle_interactive_webhook_event(&state, "star", Some("star-1"), &json!({})).await?;
    assert_eq!(non_int.outcome, "event-not-interactive");

    // 3. GitLab / Forgejo / Gitea webhooks against real PG CodeRepository with encrypted secretToken
    let gl_repo_id = Uuid::new_v4();
    let gl_secret = "gitlab-super-secret";
    let gl_enc = encrypt_secret_value(gl_secret, ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "repositoryUrl", "gitLabProjectId", "secretToken")
           VALUES ($1, 1, $2, 'gl-repo', $3, 'GitLab', 'gl-org', 'gl-app', 'https://gitlab.example.test/gl-org/gl-app', '7742', $4)"#,
    )
    .bind(gl_repo_id)
    .bind(project_id)
    .bind(format!("gl-{}", gl_repo_id.simple()))
    .bind(&gl_enc)
    .execute(pool)
    .await?;

    let fg_repo_id = Uuid::new_v4();
    let fg_secret = "forgejo-super-secret";
    let fg_enc = encrypt_secret_value(fg_secret, ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "repositoryUrl", "secretToken")
           VALUES ($1, 1, $2, 'fg-repo', $3, 'Forgejo', 'fg-org', 'fg-app', 'https://code.example.test/fg-org/fg-app', $4)"#,
    )
    .bind(fg_repo_id)
    .bind(project_id)
    .bind(format!("fg-{}", fg_repo_id.simple()))
    .bind(&fg_enc)
    .execute(pool)
    .await?;

    // Missing token / bad JSON / wrong token / origin mismatch
    assert!(handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::GitLab,
        None,
        &HeaderMap::new(),
        Bytes::from_static(b"{}"),
    )
    .await
    .is_err());

    let mut gl_hdrs = HeaderMap::new();
    gl_hdrs.insert("x-gitlab-token", HeaderValue::from_static(gl_secret));
    gl_hdrs.insert("x-gitlab-event", HeaderValue::from_static("Note Hook"));
    gl_hdrs.insert("x-gitlab-event-uuid", HeaderValue::from_static("gl-del-1"));

    // Origin mismatch fails closed
    let gl_wrong_origin = Bytes::from(serde_json::to_vec(&json!({
        "object_kind": "note",
        "project": {
            "id": 7742,
            "path_with_namespace": "gl-org/gl-app",
            "web_url": "https://evil.example.test/gl-org/gl-app"
        }
    }))?);
    assert!(handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::GitLab,
        None,
        &gl_hdrs,
        gl_wrong_origin,
    )
    .await
    .is_err());

    // Valid GitLab webhook: first fails in code handler (fence released), second succeeds, third is duplicate!
    let gl_body = Bytes::from(serde_json::to_vec(&json!({
        "object_kind": "note",
        "project": {
            "id": 7742,
            "path_with_namespace": "gl-org/gl-app",
            "web_url": "https://gitlab.example.test/gl-org/gl-app"
        }
    }))?);
    code_handler.fail_next.store(true, Ordering::SeqCst);
    let gl_err_res = handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::GitLab,
        None,
        &gl_hdrs,
        gl_body.clone(),
    )
    .await;
    assert!(
        matches!(gl_err_res, Err(DomainError::ServiceUnavailable(_))),
        "{gl_err_res:?}"
    );

    let gl_ok_res = handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::GitLab,
        Some(&gl_repo_id.to_string()),
        &gl_hdrs,
        gl_body.clone(),
    )
    .await?;
    assert_eq!(gl_ok_res.0["handled"], json!(true));
    assert_eq!(gl_ok_res.0["outcome"], json!("code-host-ok"));

    let gl_dup_res = handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::GitLab,
        None,
        &gl_hdrs,
        gl_body,
    )
    .await?;
    assert_eq!(gl_dup_res.0["outcome"], json!("duplicate-delivery"));

    // Forgejo missing sig / empty body / valid HMAC
    assert!(handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::Forgejo,
        None,
        &HeaderMap::new(),
        Bytes::from_static(b"{}"),
    )
    .await
    .is_err());
    let fg_body = Bytes::from(serde_json::to_vec(&json!({
        "action": "created",
        "repository": {
            "full_name": "fg-org/fg-app",
            "html_url": "https://code.example.test/fg-org/fg-app"
        }
    }))?);
    let fg_sig = compute_code_host_hmac_sha256(&fg_body, fg_secret).ok_or("fg hmac failed")?;
    let mut fg_hdrs = HeaderMap::new();
    fg_hdrs.insert("x-forgejo-signature", HeaderValue::from_str(&fg_sig)?);
    fg_hdrs.insert("x-forgejo-event", HeaderValue::from_static("issue_comment"));
    fg_hdrs.insert("x-forgejo-delivery", HeaderValue::from_static("fg-del-1"));
    assert!(handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::Forgejo,
        None,
        &fg_hdrs,
        Bytes::new(),
    )
    .await
    .is_err());
    let fg_ok = handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::Forgejo,
        None,
        &fg_hdrs,
        fg_body.clone(),
    )
    .await?;
    assert_eq!(fg_ok.0["handled"], json!(true));

    // When code_webhooks is None -> code-not-served
    state.code_webhooks = None;
    let not_served = handle_interactive_webhook_event(
        &state,
        "issue_comment",
        Some("ic-no-code"),
        &json!({ "action": "created" }),
    )
    .await?;
    assert_eq!(not_served.outcome, "code-not-served");

    fg_hdrs.insert("x-forgejo-delivery", HeaderValue::from_static("fg-del-2"));
    let fg_not_served = handle_code_host_webhook(
        &state,
        CodeHostWebhookProvider::Forgejo,
        None,
        &fg_hdrs,
        fg_body,
    )
    .await?;
    assert_eq!(fg_not_served.0["outcome"], json!("code-not-served"));

    Ok(())
}

#[derive(Debug)]
struct CustomChannelsEnabled;

impl EnterpriseFeatures for CustomChannelsEnabled {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == "custom-notification-channels"
    }
}

#[tokio::test]
async fn users_pg_channels_push_custom_channels_admin_and_billing_delete_cover_db_paths(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let pool = &pool;

    // Local Axum receiver for operator Slack delete webhook
    let slack_hits = Arc::new(Mutex::new(Vec::<Value>::new()));
    let slack_hits_ref = slack_hits.clone();
    let mock_router = Router::new().route(
        "/slack-deleted",
        post(move |AxumJson(payload): AxumJson<Value>| {
            let hits = slack_hits_ref.clone();
            async move {
                hits.lock().push(payload);
                StatusCode::OK
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let admin_id = insert_user(pool, "admin@users-pg.test", "Admin User", true).await?;
    let target_id = insert_user(pool, "target@users-pg.test", "Target User", false).await?;
    let project_id = insert_project(pool, "Users PG Project").await?;
    let pid_str = project_id.to_string();
    let tid_str = target_id.to_string();

    let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let admin_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: admin_id.to_string(),
        is_master_admin: true,
        session_id: None,
        exp: None,
    })?;
    let target_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: tid_str.clone(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    for uid in [admin_id, target_id] {
        auth.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![pid_str.clone()],
                global_permissions: Vec::new(),
            },
        );
        auth.set_user_tenant_permissions(
            uid.to_string(),
            pid_str.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    auth.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });

    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENC_SECRET));
    let slack_cfg = OperatorSlackWebhooks {
        on_deleted_project: Some(format!("http://{addr}/slack-deleted")),
        slack_client: Some(SlackClient::new(format!("http://{addr}"), false)),
        ..OperatorSlackWebhooks::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            operator_slack: slack_cfg,
            ..CoreDomainConfig::default()
        },
        auth,
        store,
    );
    state.enterprise_features = Arc::new(CustomChannelsEnabled);
    let app = build_router(Arc::new(state));

    // 1. PG bulk-update-profiles: updates existing user, skips/creates missing user, validates bad email/tz/lang
    let csv = concat!(
        "email,name,phone,timezone,language\n",
        "target@users-pg.test,Target Renamed,+15551112222,America/New_York,de\n",
        "newbie@users-pg.test,New Person,+15553334444,UTC,zh-TW\n",
        "bad-email,Bad,,UTC,en\n",
        "target@users-pg.test,BadTz,,Mars/Olympus,en\n",
        "target@users-pg.test,BadLang,,UTC,zz-ZZ\n",
        ",MissingEmail,,UTC,en\n"
    );
    let (st, bulk_res) = req_json(
        &app,
        Method::POST,
        "/user/bulk-update-profiles",
        &admin_tok,
        None,
        Some(json!({ "csvText": csv, "createMissingUsers": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "bulk_res: {bulk_res}");
    assert_eq!(bulk_res["updatedCount"], json!(1));
    assert_eq!(bulk_res["createdCount"], json!(1));
    assert_eq!(bulk_res["failed"].as_array().map(Vec::len), Some(4));

    // 2. PG user channel tests: slack, microsoft-teams, mattermost, webhook
    let slack_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSlack" ("_id", "version", "projectId", "userId", "slackUserId",
           "isVerified") VALUES ($1, 1, $2, $3, 'U12345TEST', true)"#,
    )
    .bind(slack_id)
    .bind(project_id)
    .bind(target_id)
    .execute(pool)
    .await?;
    let teams_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserMicrosoftTeams" ("_id", "version", "projectId", "userId",
           "microsoftTeamsUserId", "isVerified") VALUES ($1, 1, $2, $3, 'T12345TEST', true)"#,
    )
    .bind(teams_id)
    .bind(project_id)
    .bind(target_id)
    .execute(pool)
    .await?;
    let mm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserMattermost" ("_id", "version", "projectId", "userId",
           "mattermostUserId", "isVerified") VALUES ($1, 1, $2, $3, 'M12345TEST', true)"#,
    )
    .bind(mm_id)
    .bind(project_id)
    .bind(target_id)
    .execute(pool)
    .await?;
    let wh_id = Uuid::new_v4();
    let enc_wh_sec = encrypt_secret_value("wh-secret", ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "version", "projectId", "userId", "name", "webhookUrl", "secret")
           VALUES ($1, 1, $2, $3, 'Audit Webhook', 'http://127.0.0.1:9/hook', $4)"#,
    )
    .bind(wh_id)
    .bind(project_id)
    .bind(target_id)
    .bind(&enc_wh_sec)
    .execute(pool)
    .await?;

    // Non-member cannot test channel
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/user-slack/test",
        &target_tok,
        Some(&pid_str),
        Some(json!({ "itemId": slack_id.to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Add target_id as an accepted TeamMember of project_id
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Users Team', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("ut-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(target_id)
    .execute(pool)
    .await?;

    for (path, id) in [
        ("/user-slack/test", slack_id),
        ("/user-microsoft-teams/test", teams_id),
        ("/user-mattermost/test", mm_id),
        ("/user-webhook/test", wh_id),
    ] {
        let (st, res) = req_json(
            &app,
            Method::POST,
            path,
            &target_tok,
            Some(&pid_str),
            Some(json!({ "itemId": id.to_string() })),
        )
        .await?;
        // The project is connected to no chat tool, and nothing listens at the webhook's
        // address: each says that it was not sent, and why.
        assert_eq!(st, StatusCode::OK, "path {path}: {res}");
        assert_eq!(res["ok"], json!(false), "path {path}: {res}");
        assert_ne!(res["statusMessage"].as_str().unwrap_or_default(), "");
    }

    // 3. PG push register + dedup + token renewal (a test notification reaches a push service
    // in push_devices_pg.rs)
    let (st, reg1) = req_json(
        &app,
        Method::POST,
        "/user-push/register",
        &target_tok,
        Some(&pid_str),
        Some(json!({
            "projectId": pid_str,
            "deviceToken": "ExponentPushToken[audit-tok-1]",
            "deviceType": "ios",
            "deviceName": "Audit Phone",
            "isCriticalAlertEnabled": true,
            "criticalAlertSound": "default",
            "criticalAlertVolume": 80
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "reg1: {reg1}");
    let dev_id = reg1["deviceId"].as_str().ok_or("deviceId")?.to_string();

    // Dedup same token
    let (st, reg_dup) = req_json(
        &app,
        Method::POST,
        "/user-push/register",
        &target_tok,
        Some(&pid_str),
        Some(json!({
            "projectId": pid_str,
            "deviceToken": "ExponentPushToken[audit-tok-1]",
            "deviceType": "ios",
            "isCriticalAlertEnabled": false
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reg_dup["alreadyRegistered"], json!(true));

    // Renew with previousDeviceToken, once the push service has said the first token is gone
    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/user-push/{dev_id}/unverify"),
        &target_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, reg_renew) = req_json(
        &app,
        Method::POST,
        "/user-push/register",
        &target_tok,
        Some(&pid_str),
        Some(json!({
            "projectId": pid_str,
            "deviceToken": "ExponentPushToken[audit-tok-2]",
            "previousDeviceToken": "ExponentPushToken[audit-tok-1]",
            "deviceType": "ios",
            "isCriticalAlertEnabled": true
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reg_renew["deviceId"], json!(dev_id));

    // 4. PG CustomNotificationChannel instance test (DB HTTP row, DB MQTT row, explicit URL, explicit MQTT, missing ID)
    let http_chan_id = Uuid::new_v4();
    let enc_url = encrypt_secret_value("http://127.0.0.1:9/custom-chan", ENC_SECRET);
    let enc_sec = encrypt_secret_value("chan-sec", ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "transport", "webhookUrl", "secret")
           VALUES ($1, 1, 'Instance HTTP', 'http', $2, $3)"#,
    )
    .bind(http_chan_id)
    .bind(&enc_url)
    .bind(&enc_sec)
    .execute(pool)
    .await?;

    let mqtt_chan_id = Uuid::new_v4();
    let enc_broker = encrypt_secret_value("mqtt://127.0.0.1:1883", ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "version", "name", "transport", "secret", "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain", "mqttClientIdPrefix", "mqttUsername", "mqttPassword")
           VALUES ($1, 1, 'Instance MQTT', 'mqtt', $3, $2, 'oneuptime/test', 1, false, 'ou-', 'user', $3)"#,
    )
    .bind(mqtt_chan_id)
    .bind(&enc_broker)
    .bind(&enc_sec)
    .execute(pool)
    .await?;

    for payload in [
        json!({ "customNotificationChannelId": http_chan_id.to_string() }),
        json!({ "customNotificationChannelId": mqtt_chan_id.to_string() }),
        json!({ "webhookUrl": "http://127.0.0.1:9/explicit", "secret": "s1", "name": "Explicit" }),
        json!({
            "mqttBrokerUrl": "mqtt://127.0.0.1:1883",
            "mqttTopicTemplate": "ou/events",
            "mqttQos": 0,
            "mqttRetain": false,
            "mqttClientIdPrefix": "ou-test",
            "mqttUsername": "u",
            "mqttPassword": "p"
        }),
    ] {
        let (st, res) = req_json(
            &app,
            Method::POST,
            "/custom-notification-channel/instance/test",
            &admin_tok,
            None,
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "custom channel test: {res}");
        assert_eq!(res["scope"], json!("instance"));
    }
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/custom-notification-channel/instance/test",
        &admin_tok,
        None,
        Some(json!({ "customNotificationChannelId": Uuid::new_v4().to_string() })),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = req_json(
        &app,
        Method::POST,
        "/custom-notification-channel/instance/test",
        &admin_tok,
        None,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. PG billing adjust-balance (AI + SMS Add/Deduct/Set + overdraft) & delete-project with operator Slack notice
    let (st, bal_add) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/adjust-balance"),
        &admin_tok,
        Some(&pid_str),
        Some(json!({
            "data": {
                "balanceType": "AI",
                "adjustmentType": "Add",
                "amountInUSD": 25.0,
                "reason": "Grant AI credits"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "bal_add: {bal_add}");
    assert_eq!(bal_add["newBalanceInUSDCents"], json!(2500));

    let (st, bal_deduct) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/adjust-balance"),
        &admin_tok,
        Some(&pid_str),
        Some(json!({
            "data": {
                "balanceType": "AI",
                "adjustmentType": "Deduct",
                "amountInUSD": 5.0,
                "reason": "Reverse partial"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bal_deduct["newBalanceInUSDCents"], json!(2000));

    let (st, _) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/adjust-balance"),
        &admin_tok,
        Some(&pid_str),
        Some(json!({
            "data": {
                "balanceType": "AI",
                "adjustmentType": "Deduct",
                "amountInUSD": 500.0,
                "reason": "Overdraft check"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, sms_set) = req_json(
        &app,
        Method::PUT,
        &format!("/project/{project_id}/adjust-balance"),
        &admin_tok,
        Some(&pid_str),
        Some(json!({
            "data": {
                "balanceType": "SmsOrCall",
                "adjustmentType": "Set",
                "amountInUSD": 12.5,
                "reason": "Set SMS balance"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sms_set["newBalanceInUSDCents"], json!(1250));

    let (st, _) = req_json(
        &app,
        Method::POST,
        &format!("/project/{project_id}/delete-project"),
        &admin_tok,
        Some(&pid_str),
        Some(json!({ "deletionReason": "Audit complete" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Operator Slack notice is spawned async; poll briefly up to 2s.
    for _ in 0..40 {
        if !slack_hits.lock().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(slack_hits.lock().len(), 1);
    srv_handle.abort();

    Ok(())
}

struct UsedBySeedIds {
    project_id: Uuid,
    mon_status_id: Uuid,
    mon_id: Uuid,
    sp_id: Uuid,
    team_id: Uuid,
    label_id: Uuid,
    svc_id: Uuid,
    pol_id: Uuid,
    sched_id: Uuid,
    grp_id: Uuid,
    slo_id: Uuid,
}

async fn seed_extended_used_by_graph(
    pool: &PgPool,
    ids: &UsedBySeedIds,
) -> TestResult<(Uuid, Uuid)> {
    // Enable status page incident + maintenance display flags on primary status page.
    sqlx::query(
        r#"UPDATE "StatusPage"
           SET "showIncidentsOnStatusPage" = true,
               "showScheduledMaintenanceEventsOnStatusPage" = true
           WHERE "_id" = $1"#,
    )
    .bind(ids.sp_id)
    .execute(pool)
    .await?;

    // Second status page linked ONLY via MonitorGroup (proving transitive MonitorStatusPages)
    // and WITHOUT `label_id` (proving label-scoped hiddenCount == 1).
    let sp2_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "requireSsoForLogin",
               "showAnnouncementHistoryInDays", "showIncidentHistoryInDays", "showScheduledEventHistoryInDays")
           VALUES ($1, 1, $2, 'Private Group SP', 'private-group-sp', false, false, false, 14, 14, 14)"#,
    )
    .bind(sp2_id)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorGroupResource" ("_id", "version", "projectId", "monitorGroupId", "monitorId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(ids.project_id)
    .bind(ids.grp_id)
    .bind(ids.mon_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "monitorGroupId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'Group Resource', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(ids.project_id)
    .bind(sp2_id)
    .bind(ids.grp_id)
    .execute(pool)
    .await?;

    // Dependent monitor whose monitorSteps also references `pol_id` (proving MonitorDependents + OnCallPolicyMonitors).
    let dep_mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "monitorSteps", "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents", "keepResponseContent")
           VALUES ($1, 1, $2, 'Downstream Mon', 'downstream-mon', 'Website', $3, $4, true, false, false, false, false, true, false)"#,
    )
    .bind(dep_mon_id)
    .bind(ids.project_id)
    .bind(ids.mon_status_id)
    .bind(json!({ "onCallPolicies": [ids.pol_id.to_string()] }))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorDependency" ("monitorId", "dependsOnMonitorId") VALUES ($1, $2)"#,
    )
    .bind(dep_mon_id)
    .bind(ids.mon_id)
    .execute(pool)
    .await?;

    // Scheduled maintenance: one upcoming (counted) and one ended (must NOT be counted).
    let sm_sched_state = Uuid::new_v4();
    let sm_ended_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "isEndedState")
           VALUES ($1, 1, $3, 'Scheduled', 'sm-sched', '#0000ff', 1, true, false),
                  ($2, 1, $3, 'Ended', 'sm-ended', '#00ff00', 3, false, true)"#,
    )
    .bind(sm_sched_state)
    .bind(sm_ended_state)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    let sm_upcoming = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();
    let starts = Utc::now() + ChronoDuration::hours(2);
    let ends = Utc::now() + ChronoDuration::hours(3);
    for (sm_id, title, slug, state_id) in [
        (sm_upcoming, "DB Upgrade", "db-upgrade", sm_sched_state),
        (sm_ended, "Old Maint", "old-maint", sm_ended_state),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug",
                   "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "isVisibleOnStatusPage")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, true)"#,
        )
        .bind(sm_id)
        .bind(ids.project_id)
        .bind(title)
        .bind(slug)
        .bind(state_id)
        .bind(starts)
        .bind(ends)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId") VALUES ($1, $2)"#,
        )
        .bind(sm_id)
        .bind(ids.mon_id)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId") VALUES ($1, $2)"#,
        )
        .bind(sm_id)
        .bind(ids.sp_id)
        .execute(pool)
        .await?;
    }

    // Open vs resolved incident on `mon_id` (proving StatusPageOpenIncidents + bulk isOneRecordOnly).
    let inc_open_state = Uuid::new_v4();
    let inc_res_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $3, 'Investigating', 'inv', '#ff0000', 1, true, false),
                  ($2, 1, $3, 'Resolved', 'res', '#00ff00', 3, false, true)"#,
    )
    .bind(inc_open_state)
    .bind(inc_res_state)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    for (title, slug, state_id) in [
        ("API Outage", "api-outage", inc_open_state),
        ("Old Outage", "old-outage", inc_res_state),
    ] {
        let inc_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "isVisibleOnStatusPage", "isPrivate")
               VALUES ($1, 1, $2, $3, $4, $5, $6, true, false)"#,
        )
        .bind(inc_id)
        .bind(ids.project_id)
        .bind(title)
        .bind(slug)
        .bind(state_id)
        .bind(inc_sev)
        .execute(pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(inc_id)
            .bind(ids.mon_id)
            .execute(pool)
            .await?;
    }

    // MonitorRules family (3 distinct rule tables, including off rule + dynamic triggerEntityType).
    let grp_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "isEnabled")
           VALUES ($1, 1, $2, 'Group API', false)"#,
    )
    .bind(grp_rule_id)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRuleMonitor" ("incidentGroupingRuleId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(grp_rule_id)
    .bind(ids.mon_id)
    .execute(pool)
    .await?;
    let ai_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" ("_id", "version", "projectId", "name", "triggerEntityType", "isEnabled")
           VALUES ($1, 1, $2, 'Restart API', 'Alert', true)"#,
    )
    .bind(ai_rule_id)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRuleMonitor" ("autoRemediationRuleId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(ai_rule_id)
    .bind(ids.mon_id)
    .execute(pool)
    .await?;
    let rb_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RunbookRule" ("_id", "version", "projectId", "name", "triggerEntityType", "isEnabled")
           VALUES ($1, 1, $2, 'Drain Nodes', 'ScheduledMaintenance', true)"#,
    )
    .bind(rb_rule_id)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RunbookRuleMonitor" ("runbookRuleId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(rb_rule_id)
    .bind(ids.mon_id)
    .execute(pool)
    .await?;

    // MonitorTemplates + OnCallPolicyOther (IncidentTemplate) + OnCallPolicyRules (IncidentOnCallRule).
    let tpl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentTemplate" ("_id", "version", "projectId", "title", "templateName", "templateDescription", "slug")
           VALUES ($1, 1, $2, 'Failover Title', 'DB Failover', 'Steps', 'db-failover')"#,
    )
    .bind(tpl_id)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentTemplateMonitor" ("incidentTemplateId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(tpl_id)
    .bind(ids.mon_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentTemplateOnCallDutyPolicy" ("incidentTemplateId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(tpl_id)
    .bind(ids.pol_id)
    .execute(pool)
    .await?;
    let oc_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "version", "projectId", "name", "isEnabled")
           VALUES ($1, 1, $2, 'Page Primary', true)"#,
    )
    .bind(oc_rule_id)
    .bind(ids.project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(oc_rule_id)
    .bind(ids.pol_id)
    .execute(pool)
    .await?;

    // Workflow & Dashboard JSON references (monitor, schedule, on-call policy, SLO).
    let wf_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "graph")
           VALUES ($1, 1, $2, 'Alert Flow', 'alert-flow', $3)"#,
    )
    .bind(wf_id)
    .bind(ids.project_id)
    .bind(json!({ "monitor": ids.mon_id, "schedule": ids.sched_id, "policy": ids.pol_id }))
    .execute(pool)
    .await?;
    let dash_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig")
           VALUES ($1, 1, $2, 'Ops Board', 'ops-board', $3)"#,
    )
    .bind(dash_id)
    .bind(ids.project_id)
    .bind(json!({ "monitorId": ids.mon_id, "sloId": ids.slo_id }))
    .execute(pool)
    .await?;

    // Escalation rule linking Schedule + Team to OnCallDutyPolicy (verifies `detail` column).
    let esc_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order")
           VALUES ($1, 1, $2, $3, 'Primary Page', 1)"#,
    )
    .bind(esc_rule_id)
    .bind(ids.project_id)
    .bind(ids.pol_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(ids.project_id)
    .bind(ids.pol_id)
    .bind(esc_rule_id)
    .bind(ids.sched_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleTeam" ("_id", "version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "teamId")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(ids.project_id)
    .bind(ids.pol_id)
    .bind(esc_rule_id)
    .bind(ids.team_id)
    .execute(pool)
    .await?;

    // Team ownership across primary + TeamOwnedOther family tables.
    for (tbl, col, rec_id) in [
        ("MonitorOwnerTeam", "monitorId", ids.mon_id),
        ("StatusPageOwnerTeam", "statusPageId", ids.sp_id),
        ("ServiceOwnerTeam", "serviceId", ids.svc_id),
        (
            "OnCallDutyPolicyOwnerTeam",
            "onCallDutyPolicyId",
            ids.pol_id,
        ),
        (
            "OnCallDutyPolicyScheduleOwnerTeam",
            "onCallDutyPolicyScheduleId",
            ids.sched_id,
        ),
        (
            "ServiceLevelObjectiveOwnerTeam",
            "serviceLevelObjectiveId",
            ids.slo_id,
        ),
        ("DashboardOwnerTeam", "dashboardId", dash_id),
    ] {
        let sql = format!(
            r#"INSERT INTO "{tbl}" ("_id", "version", "projectId", "teamId", "{col}") VALUES ($1, 1, $2, $3, $4)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(Uuid::new_v4())
            .bind(ids.project_id)
            .bind(ids.team_id)
            .bind(rec_id)
            .execute(pool)
            .await?;
    }

    // Labels on Monitor, primary StatusPage (NOT sp2_id!), Service, OnCallPolicy, SLO.
    for (tbl, col, rec_id) in [
        ("MonitorLabel", "monitorId", ids.mon_id),
        ("StatusPageLabel", "statusPageId", ids.sp_id),
        ("ServiceLabel", "serviceId", ids.svc_id),
        ("OnCallDutyPolicyLabel", "onCallDutyPolicyId", ids.pol_id),
        (
            "ServiceLevelObjectiveLabel",
            "serviceLevelObjectiveId",
            ids.slo_id,
        ),
    ] {
        let sql = format!(r#"INSERT INTO "{tbl}" ("{col}", "labelId") VALUES ($1, $2)"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(rec_id)
            .bind(ids.label_id)
            .execute(pool)
            .await?;
    }

    // SLO burn-rate rule (switched off, linkId -> slo_id) + error budget policy tier.
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveBurnRateRule" ("_id", "version", "projectId", "serviceLevelObjectiveId",
               "name", "burnRateThreshold", "longWindowInMinutes", "shortWindowInMinutes", "isEnabled")
           VALUES ($1, 1, $2, $3, 'Fast Burn', 14.4, 60, 5, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(ids.project_id)
    .bind(ids.slo_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" ("_id", "version", "projectId", "serviceLevelObjectiveId",
               "name", "thresholdPercentage", "whatWeDo")
           VALUES ($1, 1, $2, $3, 'Freeze Deploys', 20.0, 'Block releases')"#,
    )
    .bind(Uuid::new_v4())
    .bind(ids.project_id)
    .bind(ids.slo_id)
    .execute(pool)
    .await?;

    Ok((sp2_id, dep_mon_id))
}

#[tokio::test]
async fn used_by_routes_and_core_team_scim_project_hooks_work_end_to_end_on_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin", "isEmailVerified")
           VALUES ($1, 1, 'usedby@example.com', 'UsedBy Owner', 'usedby-owner', false, true)"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    let project_id = Uuid::new_v4();
    let pid_str = project_id.to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByUserId")
           VALUES ($1, 1, 'UsedByProj', 'usedby-proj', $2)"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    // Seed all 9 record kinds + StatusPageResource pointing to Monitor
    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isArchived", "priority")
           VALUES ($1, 1, $2, 'Op', 'op', '#00ff00', true, false, 1)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents", "keepResponseContent")
           VALUES ($1, 1, $2, 'API Mon', 'api-mon', 'Website', $3, false, false, false, false, false, true, false)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(mon_status_id)
    .execute(&pool)
    .await?;
    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "requireSsoForLogin",
               "showAnnouncementHistoryInDays", "showIncidentHistoryInDays", "showScheduledEventHistoryInDays")
           VALUES ($1, 1, $2, 'Public SP', 'public-sp', false, false, false, 14, 14, 14)"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'API Resource', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sp_id)
    .bind(mon_id)
    .execute(&pool)
    .await?;
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Core Team', 'core-team')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "isArchived")
           VALUES ($1, 1, $2, 'Prod', 'prod', '#112233', false)"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Checkout', 'checkout', false)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let pol_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived",
               "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes")
           VALUES ($1, 1, $2, 'Primary', 'primary', false, false, 0)"#,
    )
    .bind(pol_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug", "coversOnlyActiveHours", "shiftConfigVersion")
           VALUES ($1, 1, $2, 'Weekly', 'weekly', false, 1)"#,
    )
    .bind(sched_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let grp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Edge', 'edge')"#,
    )
    .bind(grp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let slo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "atRiskThresholdPercentage", "deploymentsAllowed", "isArchived", "isEnabled",
               "multiMonitorMode", "sliType", "sloStatus", "targetPercentage", "windowDays", "windowType")
           VALUES ($1, 1, $2, 'API SLO', 'api-slo', 10.0, true, false, true, 'All', 'MonitorAvailability', 'Healthy', 99.9, 30, 'Rolling')"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(mon_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ($1, $2)"#)
        .bind(mon_id)
        .bind(svc_id)
        .execute(&pool)
        .await?;

    let (sp2_id, dep_mon_id) = seed_extended_used_by_graph(
        &pool,
        &UsedBySeedIds {
            project_id,
            mon_status_id,
            mon_id,
            sp_id,
            team_id,
            label_id,
            svc_id,
            pol_id,
            sched_id,
            grp_id,
            slo_id,
        },
    )
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![pid_str.clone()],
            global_permissions: vec!["CurrentUser".into(), "User".into()],
        },
    );
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        &pid_str,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    // Label-restricted viewer: can read Monitor + StatusPage ONLY for `label_id`
    // (sees `sp_id`, must NOT see `sp2_id` -> `hiddenCount == 1`).
    let viewer_id = Uuid::new_v4();
    resolver.set_user_global_permissions(
        viewer_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![pid_str.clone()],
            global_permissions: vec!["CurrentUser".into(), "User".into()],
        },
    );
    resolver.set_user_tenant_permissions(
        viewer_id.to_string(),
        &pid_str,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectMonitor").with_labels(vec![label_id.to_string()]),
                UserPermission::allow("ReadProjectStatusPage")
                    .with_labels(vec![label_id.to_string()]),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let viewer_tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id.to_string(),
        session_id: Some("sess-usedby-viewer".into()),
        is_master_admin: false,
        exp: None,
    })?;
    let tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some("sess-usedby".into()),
        is_master_admin: false,
        exp: None,
    })?;
    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let state =
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), resolver, store);
    let app = build_router(Arc::new(state));

    let find_group = |body: &Value, relation: &str| -> Result<Value, Box<dyn std::error::Error>> {
        body["groups"]
            .as_array()
            .and_then(|g| g.iter().find(|x| x["relation"] == relation))
            .cloned()
            .ok_or_else(|| format!("missing relation {relation} in {body}").into())
    };

    // 1. GET /used-by/{recordKind}/{recordId} across all 9 kinds (all 42 Node-parity relations)
    let mut total_relations = 0usize;
    for (kind, id, expected_rel_count) in [
        ("monitor", mon_id, 9usize),
        ("on-call-schedule", sched_id, 1),
        ("service", svc_id, 2),
        ("status-page", sp_id, 2),
        ("team", team_id, 7),
        ("label", label_id, 12),
        ("on-call-policy", pol_id, 4),
        ("monitor-group", grp_id, 2),
        ("slo", slo_id, 3),
    ] {
        let (st, body) = req_json(
            &app,
            Method::GET,
            &format!("/used-by/{kind}/{id}"),
            &tok,
            Some(&pid_str),
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{kind}: {body}");
        let rel_count = body["groups"].as_array().map(Vec::len).unwrap_or(0);
        assert_eq!(rel_count, expected_rel_count, "{kind} groups: {body}");
        total_relations += rel_count;

        match kind {
            "monitor" => {
                // Direct SP + transitive MonitorGroup SP = 2.
                assert_eq!(find_group(&body, "MonitorStatusPages")?["count"], 2);
                assert_eq!(find_group(&body, "MonitorGroups")?["count"], 1);
                assert_eq!(find_group(&body, "MonitorSlos")?["count"], 1);
                // Only upcoming maintenance counted, not ended.
                assert_eq!(
                    find_group(&body, "MonitorScheduledMaintenance")?["count"],
                    1
                );
                let dep = find_group(&body, "MonitorDependents")?;
                assert_eq!(dep["count"], 1);
                assert_eq!(dep["rows"][0]["id"], dep_mon_id.to_string());
                assert_eq!(dep["rows"][0]["name"], "Downstream Mon");
                assert!(dep["rows"][0]["isOff"].is_null());
                let rules = find_group(&body, "MonitorRules")?;
                assert_eq!(rules["count"], 3, "MonitorRules: {rules}");
                assert_eq!(rules["parts"].as_array().map(Vec::len), Some(3));
                let rule_rows = rules["rows"].as_array().ok_or("rule rows")?;
                assert!(rule_rows
                    .iter()
                    .any(|r| r["rowKind"] == "IncidentGroupingRule" && r["isOff"] == true));
                assert!(rule_rows.iter().any(|r| r["rowKind"] == "AlertAiRule"));
                assert!(rule_rows
                    .iter()
                    .any(|r| r["rowKind"] == "MaintenanceRunbookRule"));
                let tpls = find_group(&body, "MonitorTemplates")?;
                assert_eq!(tpls["count"], 1);
                assert_eq!(tpls["rows"][0]["name"], "DB Failover");
                assert_eq!(find_group(&body, "MonitorWorkflows")?["count"], 1);
                assert_eq!(find_group(&body, "MonitorDashboards")?["count"], 1);
            }
            "on-call-schedule" => {
                let pols = find_group(&body, "ScheduleOnCallPolicies")?;
                assert_eq!(pols["count"], 1);
                assert_eq!(pols["rows"][0]["detail"], "Primary Page");
            }
            "service" => {
                assert_eq!(find_group(&body, "ServiceMonitors")?["count"], 1);
                assert_eq!(find_group(&body, "ServiceSlos")?["count"], 1);
            }
            "status-page" => {
                let open = find_group(&body, "StatusPageOpenIncidents")?;
                assert_eq!(open["count"], 1, "open incidents: {open}");
                assert_eq!(open["rows"][0]["name"], "API Outage");
                assert_eq!(find_group(&body, "StatusPageMaintenance")?["count"], 1);
            }
            "team" => {
                let pols = find_group(&body, "TeamOnCallPolicies")?;
                assert_eq!(pols["count"], 1);
                assert_eq!(pols["rows"][0]["detail"], "Primary Page");
                assert_eq!(find_group(&body, "TeamOwnedMonitors")?["count"], 1);
                assert_eq!(find_group(&body, "TeamOwnedStatusPages")?["count"], 1);
                assert_eq!(find_group(&body, "TeamOwnedServices")?["count"], 1);
                assert_eq!(find_group(&body, "TeamOwnedOnCallPolicies")?["count"], 1);
                assert_eq!(find_group(&body, "TeamOwnedSchedules")?["count"], 1);
                let other = find_group(&body, "TeamOwnedOther")?;
                assert_eq!(other["count"], 2, "TeamOwnedOther: {other}");
                assert_eq!(other["parts"].as_array().map(Vec::len), Some(2));
            }
            "label" => {
                assert_eq!(find_group(&body, "LabelMonitors")?["count"], 1);
                assert_eq!(find_group(&body, "LabelStatusPages")?["count"], 1);
                assert_eq!(find_group(&body, "LabelServices")?["count"], 1);
                assert_eq!(find_group(&body, "LabelOnCallPolicies")?["count"], 1);
                assert_eq!(find_group(&body, "LabelSlos")?["count"], 1);
            }
            "on-call-policy" => {
                assert_eq!(find_group(&body, "OnCallPolicyRules")?["count"], 1);
                let pmon = find_group(&body, "OnCallPolicyMonitors")?;
                assert_eq!(pmon["count"], 1);
                assert_eq!(pmon["rows"][0]["isOff"], true);
                assert_eq!(find_group(&body, "OnCallPolicyOther")?["count"], 1);
                assert_eq!(find_group(&body, "OnCallPolicyWorkflows")?["count"], 1);
            }
            "monitor-group" => {
                assert_eq!(find_group(&body, "MonitorGroupStatusPages")?["count"], 1);
                assert_eq!(find_group(&body, "MonitorGroupSlos")?["count"], 1);
            }
            "slo" => {
                let burn = find_group(&body, "SloBurnRateRules")?;
                assert_eq!(burn["count"], 1);
                assert_eq!(burn["rows"][0]["linkId"], slo_id.to_string());
                assert_eq!(burn["rows"][0]["isOff"], true);
                assert_eq!(find_group(&body, "SloErrorBudgetPolicies")?["count"], 1);
                assert_eq!(find_group(&body, "SloDashboards")?["count"], 1);
            }
            _ => {}
        }
    }
    assert_eq!(total_relations, 42);

    // Label-restricted viewer sees sp_id (count == 1) and never sees sp2_id (hiddenCount == 1).
    let (st, viewer_body) = req_json(
        &app,
        Method::GET,
        &format!("/used-by/monitor/{mon_id}"),
        &viewer_tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "viewer summary: {viewer_body}");
    let viewer_sp = find_group(&viewer_body, "MonitorStatusPages")?;
    assert_eq!(viewer_sp["count"], 1);
    assert_eq!(viewer_sp["hiddenCount"], 1);
    assert_eq!(viewer_sp["rows"][0]["id"], sp_id.to_string());
    assert!(!viewer_sp.to_string().contains(&sp2_id.to_string()));

    // Bulk POST /used-by/status-page omits isOneRecordOnly (`StatusPageOpenIncidents`).
    let (st, sp_bulk) = req_json(
        &app,
        Method::POST,
        "/used-by/status-page",
        &tok,
        Some(&pid_str),
        Some(json!({ "recordIds": [sp_id.to_string()] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "status-page bulk: {sp_bulk}");
    assert!(
        !sp_bulk["groups"]
            .as_array()
            .is_some_and(|g| g.iter().any(|x| x["relation"] == "StatusPageOpenIncidents")),
        "StatusPageOpenIncidents must be omitted from bulk summary: {sp_bulk}"
    );
    assert_eq!(find_group(&sp_bulk, "StatusPageMaintenance")?["count"], 1);

    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/used-by/unknown/{mon_id}"),
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_json(
        &app,
        Method::GET,
        "/used-by/monitor/not-a-uuid",
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. GET /used-by/monitor/{id}/{relation} valid + invalid relation
    let (st, page) = req_json(
        &app,
        Method::GET,
        &format!("/used-by/monitor/{mon_id}/MonitorStatusPages?skip=0&limit=5"),
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(page["count"], 2);
    let (st, _) = req_json(
        &app,
        Method::GET,
        &format!("/used-by/monitor/{mon_id}/BadRelation"),
        &tok,
        Some(&pid_str),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. POST /used-by/monitor bulk summary + error cases
    let (st, bulk) = req_json(
        &app,
        Method::POST,
        "/used-by/monitor",
        &tok,
        Some(&pid_str),
        Some(json!({ "recordIds": [mon_id.to_string(), mon_id.to_string()] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{bulk}");
    assert_eq!(find_group(&bulk, "MonitorWorkflows")?["count"], 1);
    assert_eq!(find_group(&bulk, "MonitorDashboards")?["count"], 1);

    // As many as Select All loads (#18799): only the last of them is used by anything.
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents", "keepResponseContent")
           SELECT gen_random_uuid(), 1, $1, 'Selected ' || number, 'selected-' || number, 'Website', $2,
               false, false, false, false, false, true, false
           FROM generate_series(1, 9999) AS number"#,
    )
    .bind(project_id)
    .bind(mon_status_id)
    .execute(&pool)
    .await?;
    let mut selected: Vec<String> = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "Monitor" WHERE "projectId" = $1 AND "slug" LIKE 'selected-%'"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    selected.push(mon_id.to_string());
    let (st, of_selection) = req_json(
        &app,
        Method::POST,
        "/used-by/monitor",
        &tok,
        Some(&pid_str),
        Some(json!({ "recordIds": selected })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{of_selection}");
    assert_eq!(of_selection["recordCount"], 10_000);
    assert_eq!(of_selection["groups"], bulk["groups"]);
    selected.push(Uuid::new_v4().to_string());

    for bad in [
        json!({ "recordIds": selected }),
        json!({}),
        json!({ "recordIds": [] }),
        json!({ "recordIds": [123] }),
        json!({ "recordIds": ["not-uuid"] }),
    ] {
        let (st, _) = req_json(
            &app,
            Method::POST,
            "/used-by/monitor",
            &tok,
            Some(&pid_str),
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // 4. Core hooks (FileHooks, ProjectHooks SSO & plan update guards)
    let mut registry = PgHookRegistry::new();
    register_model_hooks_with_billing(
        &mut registry,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        ProjectBillingConfig {
            billing_enabled: true,
            ..ProjectBillingConfig::default()
        },
    )?;
    let hook_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENC_SECRET.to_string(),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let non_root = InteractionProps {
        user_id: Some(user_id.to_string()),
        tenant_id: Some(pid_str.clone()),
        ..InteractionProps::default()
    };

    // FileHooks: non-root update/delete refused
    let file_tbl = find_table("File").ok_or("File")?;
    let file_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "name", "slug", "fileType", "isPublic", "file")
           VALUES ($1, 1, 'logo.png', 'logo-png', 'image/png', true, E'\\x89504e47')"#,
    )
    .bind(file_id)
    .execute(&pool)
    .await?;
    assert!(hook_svc
        .update_by(
            file_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(file_id.to_string()))]),
                Map::from_iter([("name".into(), json!("hack.png"))]),
                non_root.clone(),
            ),
        )
        .await
        .is_err());
    assert!(hook_svc
        .delete_by(
            file_tbl,
            DeleteBy::new(
                Map::from_iter([("_id".into(), json!(file_id.to_string()))]),
                non_root.clone()
            ),
        )
        .await
        .is_err());

    // ProjectHooks: direct plan update refused + SSO requirement without SSO provider refused
    let proj_tbl = find_table("Project").ok_or("Project")?;
    assert!(hook_svc
        .update_by(
            proj_tbl,
            UpdateBy::new(
                Map::from_iter([("_id".into(), json!(pid_str))]),
                Map::from_iter([("paymentProviderPlanId".into(), json!("plan_enterprise"))]),
                non_root.clone(),
            ),
        )
        .await
        .is_err());

    Ok(())
}

#[derive(Debug)]
struct MockCa {
    lets_encrypt: bool,
    refusal: Option<String>,
    fail_err: Option<CertificateOrderError>,
    ordered: Mutex<Vec<String>>,
}

#[async_trait]
impl CertificateAuthority for MockCa {
    fn is_lets_encrypt(&self) -> bool {
        self.lets_encrypt
    }
    fn refusal(&self) -> Option<String> {
        self.refusal.clone()
    }
    async fn order_and_store(&self, domain: &str) -> Result<(), CertificateOrderError> {
        if let Some(err) = &self.fail_err {
            return Err(err.clone());
        }
        self.ordered.lock().push(domain.to_string());
        Ok(())
    }
}

struct MockCname(bool);

#[async_trait]
impl CnameCheck for MockCname {
    async fn is_cname_valid(&self, _domain: &str) -> bool {
        self.0
    }
}

struct MockRecorded(AtomicBool);

#[async_trait]
impl RecordAsOrdered for MockRecorded {
    async fn record_as_ordered(&self) -> Result<(), String> {
        self.0.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn custom_domain_certificates_orders_lifecycle_works_on_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);

    // Pure helpers
    assert_eq!(
        OrderFailure::NotEligible("bad cname".into()).said(),
        "bad cname"
    );
    assert_eq!(
        OrderFailure::Failed(CertificateOrderError {
            message: "acme down".into(),
            cause: CertificateOrderFailureCause::Other,
        })
        .said(),
        "acme down"
    );
    assert!(!OrderFailure::Failed(CertificateOrderError {
        message: String::new(),
        cause: CertificateOrderFailureCause::Other,
    })
    .said()
    .is_empty());
    assert!(!OrderFailure::Unavailable("no cache".into())
        .said()
        .is_empty());
    assert!(OrderLimit::default().timeout.as_secs() > 0);

    let local = Arc::new(LocalCacheBackend::new(256));
    let cache: Arc<dyn CacheBackend> = Arc::clone(&local) as Arc<dyn CacheBackend>;
    let counters: Arc<dyn AtomicCacheBackend> = Arc::clone(&local) as Arc<dyn AtomicCacheBackend>;
    let sem = Semaphore::in_process();
    let ca_ok = Arc::new(MockCa {
        lets_encrypt: true,
        refusal: None,
        fail_err: None,
        ordered: Mutex::new(Vec::new()),
    });
    let orders = CertificateOrders::new(
        pool.clone(),
        Arc::clone(&cache),
        Some(Arc::clone(&counters)),
        sem.clone(),
        Arc::clone(&ca_ok) as Arc<dyn CertificateAuthority>,
    );
    assert!(format!("{orders:?}").contains("has_counters"));
    let _ = orders.pool();
    let _ = orders.cache();

    // try_lock + release + double lock returns None
    let lock1 = orders.try_lock("Status.Example.COM").await.ok_or("lock1")?;
    assert_eq!(lock1.domain(), "status.example.com");
    assert!(lock1.is_held());
    assert!(orders.try_lock("status.example.com").await.is_none());
    orders.release(lock1).await;

    // take_share (Sweep & OnDemand) + take_allowance
    let now = Utc::now();
    assert!(
        orders
            .take_share(
                OrderShare::Sweep {
                    budget: "status-pages",
                    max_per_window: 2,
                },
                now,
            )
            .await
    );
    assert!(
        orders
            .take_share(
                OrderShare::OnDemand {
                    project_id: Some("proj-1"),
                },
                now,
            )
            .await
    );
    assert!(
        orders
            .take_allowance(
                CertificateOrderReason::FirstCertificate,
                now,
                "ok.example.com",
            )
            .await
    );

    // order_cert with failing CNAME -> NotEligible
    let bad_cname = MockCname(false);
    let r_bad_cname = orders
        .order_cert(OrderCert {
            domain: "nocname.example.com",
            reason: CertificateOrderReason::Reissue,
            validate_cname: Some(&bad_cname),
            lock: None,
            share: None,
            deadline: None,
        })
        .await;
    assert!(matches!(r_bad_cname, Err(OrderFailure::NotEligible(_))));

    // order_cert with valid CNAME -> Ordered
    let good_cname = MockCname(true);
    let r_ok = orders
        .order_cert(OrderCert {
            domain: "ok.example.com",
            reason: CertificateOrderReason::FirstCertificate,
            validate_cname: Some(&good_cname),
            lock: None,
            share: Some(OrderShare::Sweep {
                budget: "domains",
                max_per_window: 5,
            }),
            deadline: None,
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(r_ok, CertificateOrderOutcome::Ordered);
    assert_eq!(
        ca_ok.ordered.lock().as_slice(),
        &["ok.example.com".to_string()]
    );

    // order_if_missing on missing domain orders a cert; claim_on_demand grants then refuses
    let recorded = MockRecorded(AtomicBool::new(false));
    let r_first = orders
        .order_if_missing(
            FirstOrder {
                domain: "first.example.com",
                renew_if_expired: false,
                validate_cname: Some(&good_cname),
                share: None,
                deadline: None,
            },
            &recorded,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(r_first, CertificateOrderOutcome::Ordered);
    assert_eq!(
        orders.claim_on_demand("ondemand.example.com").await,
        OnDemandClaim::Granted
    );
    assert!(matches!(
        orders.claim_on_demand("ondemand.example.com").await,
        OnDemandClaim::Taken { .. }
    ));

    // Authority refusal & authority error paths
    let ca_refused = Arc::new(MockCa {
        lets_encrypt: false,
        refusal: Some("no acme key".into()),
        fail_err: None,
        ordered: Mutex::new(Vec::new()),
    });
    let orders_ref = CertificateOrders::new(
        pool.clone(),
        Arc::clone(&cache),
        Some(Arc::clone(&counters)),
        sem.clone(),
        ca_refused,
    );
    let r_ref = orders_ref
        .order_cert(OrderCert {
            domain: "ref.example.com",
            reason: CertificateOrderReason::Reissue,
            validate_cname: None,
            lock: None,
            share: None,
            deadline: None,
        })
        .await;
    assert!(matches!(r_ref, Err(OrderFailure::Failed(_))));

    let ca_err = Arc::new(MockCa {
        lets_encrypt: false,
        refusal: None,
        fail_err: Some(CertificateOrderError {
            message: "challenge failed".into(),
            cause: CertificateOrderFailureCause::IncorrectResponse,
        }),
        ordered: Mutex::new(Vec::new()),
    });
    let orders_err = CertificateOrders::new(pool, cache, Some(counters), sem, ca_err);
    let r_err = orders_err
        .order_cert(OrderCert {
            domain: "err.example.com",
            reason: CertificateOrderReason::Reissue,
            validate_cname: None,
            lock: None,
            share: None,
            deadline: None,
        })
        .await;
    assert!(matches!(r_err, Err(OrderFailure::Failed(_))));
    Ok(())
}

struct NoPrimaryPoolExecutor(SqlxPgExecutor);

#[async_trait]
impl PgExecutor for NoPrimaryPoolExecutor {
    async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError> {
        self.0.find(req).await
    }
    async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError> {
        self.0.count(req).await
    }
    async fn count_by_group(
        &self,
        req: &CountByGroupExecRequest,
    ) -> Result<CountByGroupResult, DbError> {
        self.0.count_by_group(req).await
    }
    async fn insert(&self, req: &InsertExecRequest) -> Result<InsertExecResult, DbError> {
        self.0.insert(req).await
    }
    async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError> {
        self.0.update(req).await
    }
    async fn delete(&self, req: &DeleteExecRequest) -> Result<DeleteExecResult, DbError> {
        self.0.delete(req).await
    }
    async fn lock_list<'a>(
        &'a self,
        req: &LockListExecRequest,
    ) -> Result<Box<dyn LockedList + 'a>, DbError> {
        self.0.lock_list(req).await
    }
    async fn read_m2m_pairs(
        &self,
        join_table: &str,
        src_col: &str,
        dst_col: &str,
        src_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
        self.0
            .read_m2m_pairs(join_table, src_col, dst_col, src_ids)
            .await
    }
    async fn read_owners(
        &self,
        owner_user_table: &str,
        owner_team_table: &str,
        fk_col: &str,
        record_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError> {
        self.0
            .read_owners(owner_user_table, owner_team_table, fk_col, record_ids)
            .await
    }
    fn primary_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }
}

#[tokio::test]
async fn async_guards_fallback_without_primary_pool_work_on_pg() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(&pool, "nopool@example.com", "NoPool Owner", false).await?;
    let project_id = insert_project(&pool, "NoPoolProject").await?;
    let pid_str = project_id.to_string();
    let proj_tbl = find_table("Project").ok_or("Project table")?;

    let svc = PgService::new(
        Arc::new(NoPrimaryPoolExecutor(SqlxPgExecutor::new(
            pool.clone(),
            None,
        ))),
        PgServiceConfig::default(),
    );
    assert!(svc.primary_pool().is_none());

    // 1. assert_public_note_approval_can_turn_on without primary_pool (fail -> seed step -> pass)
    let mut upd_approval = UpdateBy::new(
        Map::from_iter([("_id".into(), json!(pid_str))]),
        Map::from_iter([("requireApprovalForIncidentPublicNotes".into(), json!(true))]),
        InteractionProps::root(),
    );
    assert!(
        assert_public_note_approval_can_turn_on(&svc, proj_tbl, &mut upd_approval)
            .await
            .is_err()
    );

    let step_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStep" ("_id", "version", "projectId", "eventType", "name", "order")
           VALUES ($1, 1, $2, 'Incident', 'Step 1', 1)"#,
    )
    .bind(step_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId") VALUES ($1, $2)"#,
    )
    .bind(step_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    let mut upd_approval_ok = UpdateBy::new(
        Map::from_iter([("_id".into(), json!(pid_str))]),
        Map::from_iter([("requireApprovalForIncidentPublicNotes".into(), json!(true))]),
        InteractionProps::root(),
    );
    assert_public_note_approval_can_turn_on(&svc, proj_tbl, &mut upd_approval_ok).await?;

    // 2. assert_require_on_call_policy_can_turn_on without primary_pool (fail -> seed policy -> pass)
    let mut upd_oncall = UpdateBy::new(
        Map::from_iter([("_id".into(), json!(pid_str))]),
        Map::from_iter([(
            "requireOnCallPolicyWhenDeclaringIncident".into(),
            json!(true),
        )]),
        InteractionProps::root(),
    );
    assert!(
        assert_require_on_call_policy_can_turn_on(&svc, proj_tbl, &mut upd_oncall)
            .await
            .is_err()
    );
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Primary OnCall', 'primary-oncall', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut upd_oncall_ok = UpdateBy::new(
        Map::from_iter([("_id".into(), json!(pid_str))]),
        Map::from_iter([(
            "requireOnCallPolicyWhenDeclaringIncident".into(),
            json!(true),
        )]),
        InteractionProps::root(),
    );
    assert_require_on_call_policy_can_turn_on(&svc, proj_tbl, &mut upd_oncall_ok).await?;

    // 3. count_incoming_request_secrets & assert_incoming_request_secret_can_turn_on without primary_pool
    let mut upd_secret = UpdateBy::new(
        Map::from_iter([("_id".into(), json!(pid_str))]),
        Map::from_iter([("requireIncomingRequestSecret".into(), json!(true))]),
        InteractionProps::root(),
    );
    assert!(
        assert_incoming_request_secret_can_turn_on(&svc, proj_tbl, &mut upd_secret)
            .await
            .is_err()
    );

    let sec_all = Uuid::new_v4();
    let sec_mon = Uuid::new_v4();
    let sec_lbl = Uuid::new_v4();
    let sec_other = Uuid::new_v4();
    for (sid, name, mode) in [
        (sec_all, "All", "All Monitors"),
        (sec_mon, "Specific", "Specific Monitors"),
        (sec_lbl, "Labels", "Monitors With Labels"),
        (sec_other, "Unknown", "NoneMode"),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "monitorAccess", "secretValue")
               VALUES ($1, 1, $2, $3, $4, 'secret-val')"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(mode)
        .execute(&pool)
        .await?;
    }
    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
           VALUES ($1, 1, $2, 'Up', 'up', '#00ff00', true, false, 1)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'Webhook Mon', 'webhook-mon', 'Incoming Request', $3)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(mon_status)
    .execute(&pool)
    .await?;
    let lbl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Prod', 'prod', '#ff0000')"#,
    )
    .bind(lbl_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecretMonitor" ("incomingRequestSecretId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(sec_mon)
    .bind(mon_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecretLabel" ("incomingRequestSecretId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(sec_lbl)
    .bind(lbl_id)
    .execute(&pool)
    .await?;

    let excluded = std::collections::HashSet::from([sec_other.to_string().to_ascii_lowercase()]);
    let (total, covering) = count_incoming_request_secrets(&svc, &pid_str, &excluded).await?;
    assert_eq!(total, 3);
    assert_eq!(covering, 3);

    let mut upd_secret_ok = UpdateBy::new(
        Map::from_iter([("_id".into(), json!(pid_str))]),
        Map::from_iter([("requireIncomingRequestSecret".into(), json!(true))]),
        InteractionProps::root(),
    );
    assert_incoming_request_secret_can_turn_on(&svc, proj_tbl, &mut upd_secret_ok).await?;

    // 4. apply_call_voice_rules & apply_creator_checks_and_contact without primary_pool
    let mut data_voice = Map::from_iter([
        ("onCallCallVoiceProvider".into(), json!("Twilio")),
        ("onCallCallVoice".into(), json!("alice")),
    ]);
    apply_call_voice_rules(&svc, &mut data_voice, &InteractionProps::root(), true).await?;
    let mut data_creator = Map::from_iter([("name".into(), json!("Proj"))]);
    apply_creator_checks_and_contact(
        &svc,
        proj_tbl,
        &mut data_creator,
        &InteractionProps {
            user_id: Some(user_id.to_string()),
            ..InteractionProps::default()
        },
    )
    .await?;

    // 5. NetworkSiteTypeHooks without primary_pool: create with explicit _id exercises
    //    assert_parent_is_valid(..., cached_types = None), and reparenting an ancestor under a
    //    descendant's site exercises assert_existing_sites_would_not_invert's PgService fallback.
    let mut site_hooks = PgHookRegistry::new();
    ou_domain_core::hooks::register_model_hooks(&mut site_hooks)?;
    let site_svc = PgService::new(
        Arc::new(NoPrimaryPoolExecutor(SqlxPgExecutor::new(
            pool.clone(),
            None,
        ))),
        PgServiceConfig {
            hooks: site_hooks,
            ..PgServiceConfig::default()
        },
    );
    let nst_tbl = find_table("NetworkSiteType").ok_or("NetworkSiteType table")?;
    let region_id = Uuid::new_v4();
    let campus_id = Uuid::new_v4();
    let building_id = Uuid::new_v4();
    let _ = site_svc
        .create(
            nst_tbl,
            Map::from_iter([
                ("_id".into(), json!(region_id.to_string())),
                ("projectId".into(), json!(pid_str)),
                ("name".into(), json!("Region")),
                ("slug".into(), json!("region-np")),
                ("isUnitLevel".into(), json!(false)),
            ]),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let _ = site_svc
        .create(
            nst_tbl,
            Map::from_iter([
                ("_id".into(), json!(campus_id.to_string())),
                ("projectId".into(), json!(pid_str)),
                ("name".into(), json!("Campus")),
                ("slug".into(), json!("campus-np")),
                ("isUnitLevel".into(), json!(false)),
                (
                    "parentNetworkSiteTypeId".into(),
                    json!(region_id.to_string()),
                ),
            ]),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let _ = site_svc
        .create(
            nst_tbl,
            Map::from_iter([
                ("_id".into(), json!(building_id.to_string())),
                ("projectId".into(), json!(pid_str)),
                ("name".into(), json!("Building")),
                ("slug".into(), json!("building-np")),
                ("isUnitLevel".into(), json!(false)),
            ]),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let site_parent = Uuid::new_v4();
    let site_child = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" (
               "_id", "projectId", "name", "slug", "networkSiteTypeId",
               "healthRollupPolicy", "nextRollupDueAt", "offlineThresholdPercent",
               "shouldAlertWhenUnhealthy", "version"
           ) VALUES ($1, $2, 'Parent Site', 'parent-site-np', $3, 'AnyUnhealthy', now(), 50, false, 1)"#,
    )
    .bind(site_parent)
    .bind(project_id)
    .bind(building_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" (
               "_id", "projectId", "name", "slug", "networkSiteTypeId", "parentSiteId",
               "healthRollupPolicy", "nextRollupDueAt", "offlineThresholdPercent",
               "shouldAlertWhenUnhealthy", "version"
           ) VALUES ($1, $2, 'Child Site', 'child-site-np', $3, $4, 'AnyUnhealthy', now(), 50, false, 1)"#,
    )
    .bind(site_child)
    .bind(project_id)
    .bind(campus_id)
    .bind(site_parent)
    .execute(&pool)
    .await?;

    // Moving Building under Campus would invert existing Parent Site (Building) -> Child Site (Campus).
    let invert_err = site_svc
        .update_one_by_id(
            nst_tbl,
            building_id,
            Map::from_iter([(
                "parentNetworkSiteTypeId".into(),
                json!(campus_id.to_string()),
            )]),
            None,
            &InteractionProps::root(),
        )
        .await;
    assert!(
        matches!(invert_err, Err(DbError::BadData(ref m)) if m.contains("existing site")),
        "expected inversion refusal without primary_pool, got {invert_err:?}"
    );

    Ok(())
}

#[derive(Debug, Default)]
struct RecordingAccessAnnouncer {
    changes: Mutex<Vec<AccessChange>>,
}

#[async_trait]
impl AccessChangeAnnouncer for RecordingAccessAnnouncer {
    async fn announce(&self, change: AccessChange) {
        self.changes.lock().push(change);
    }
}

/// Thin wrapper around `InMemoryAuthResolver` that records every `forget_current_plan` call.
#[derive(Debug)]
struct PlanForgetTrackingAuth {
    inner: Arc<InMemoryAuthResolver>,
    forgotten_plans: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl AuthResolver for PlanForgetTrackingAuth {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        self.inner.is_mcp_oauth_enabled().await
    }

    async fn is_enterprise_edition(&self) -> bool {
        self.inner.is_enterprise_edition().await
    }

    async fn verify_mcp_delegation(
        &self,
        raw_token: &str,
    ) -> Result<ou_base_api::McpDelegationClaims, DbError> {
        self.inner.verify_mcp_delegation(raw_token).await
    }

    async fn resolve_api_key(
        &self,
        key_uuid: Uuid,
    ) -> Result<Option<ou_base_api::ResolvedApiKey>, DbError> {
        self.inner.resolve_api_key(key_uuid).await
    }

    async fn resolve_user_session(&self, raw_token: &str) -> Result<UserSessionClaims, DbError> {
        self.inner.resolve_user_session(raw_token).await
    }

    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError> {
        self.inner.is_user_blocked(user_id).await
    }

    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        self.inner.get_project(project_id).await
    }

    async fn forget_current_plan(&self, project_id: &str) {
        self.forgotten_plans.lock().push(project_id.to_string());
        self.inner.forget_current_plan(project_id).await;
    }

    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<ou_base_api::SsoCheckStatus, DbError> {
        self.inner
            .check_project_sso(user_id, project_id, headers)
            .await
    }

    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        self.inner.get_user_global_permissions(user_id).await
    }

    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        self.inner
            .get_user_tenant_permissions(user_id, project_id)
            .await
    }

    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        self.inner.get_user_team_ids(user_id, project_id).await
    }
}

/// Billing provider that asserts `"Project"` is ALREADY deleted in PostgreSQL before
/// cancelling any Stripe subscription (`R2-T2-03` DB-delete-before-Stripe-cancel invariant).
#[derive(Debug)]
struct OrderingBillingProvider {
    pool: sqlx::PgPool,
    project_id: Uuid,
    timeline: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl BillingProvider for OrderingBillingProvider {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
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
        Ok(false)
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

    async fn extend_trial(&self, _: &str, _: u32, now: i64) -> Result<i64, BillingError> {
        Ok(now)
    }

    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        let still_exists: bool =
            sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "Project" WHERE "_id" = $1)"#)
                .bind(self.project_id)
                .fetch_one(&self.pool)
                .await
                .map_err(|e| BillingError::StripeApi {
                    status: 500,
                    message: e.to_string(),
                })?;
        self.timeline.lock().push(format!(
            "stripe:cancel:{subscription_id}:project_exists={still_exists}"
        ));
        Ok(())
    }

    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(0)
    }

    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Ok(Vec::new())
    }

    async fn get_subscription(&self, id: &str) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: id.to_string(),
            customer_id: "cus_ord".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: None,
            collection_method: None,
        })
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
        Ok(false)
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
        Ok("seti_ord".to_string())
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
        Err(BillingError::NotEnabled)
    }
}

/// Spy hook in the place of `ou-ee`'s `ProjectBillingHooks` (`beforeProjectsDelete` &
/// `afterProjectsDelete`), which keeps what there is to keep of a deleted project.
#[derive(Debug)]
struct MarketplaceProjectDeleteSpyHooks {
    pool: sqlx::PgPool,
    timeline: Arc<Mutex<Vec<String>>>,
    refuse_before_delete: bool,
}

#[async_trait]
impl ModelHooks for MarketplaceProjectDeleteSpyHooks {
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let project_id = delete_by
            .query
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let exists = if let Some(pid) = project_id {
            sqlx::query_scalar::<_, bool>(
                r#"SELECT EXISTS (SELECT 1 FROM "Project" WHERE "_id" = $1)"#,
            )
            .bind(pid)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(false)
        } else {
            false
        };
        let why = delete_by.misc_data_props.get("deletionReason");
        self.timeline.lock().push(format!(
            "ee:before_delete:project_exists={exists}:why={}",
            why.and_then(Value::as_str).unwrap_or("not said")
        ));
        if self.refuse_before_delete {
            return Err(DbError::BadData(
                "Refused by pre-delete marketplace guard".to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.timeline.lock().push("ee:after_delete".to_string());
        Ok(())
    }
}

/// Regression test for `#16347` (`R2-T2-03`):
/// - `POST /project/:id/delete-project` deletes through `PgService::delete_by`, firing both
///   `ProjectHooks` and Enterprise `ProjectBillingHooks` (`on_before_delete` / `on_delete_success`).
/// - DB deletion completes BEFORE Stripe subscription cancellation (`project_exists=false`).
/// - The Enterprise hooks are told why the project goes. The community server itself keeps
///   nothing of it in `DeletedProject`, whether it bills or not (#17870).
/// - Plan cache (`forget_current_plan`) and realtime `AccessChange` (`ProjectBlockChanged` +
///   `PermissionsChanged`) are invalidated on delete.
/// - If `on_before_delete` refuses deletion, Stripe is NEVER cancelled.
#[tokio::test]
async fn delete_project_routes_through_pg_service_hooks_orders_stripe_after_db_and_invalidates_caches(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let owner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin", "isEmailVerified")
           VALUES ($1, 1, 'del-owner@example.test', 'Del Owner', 'del-owner', false, true)"#,
    )
    .bind(owner_id)
    .execute(&pool)
    .await?;

    // --- Scenario A: billing_enabled = true, ProjectHooks + EE MarketplaceSpyHooks ---
    let proj_a = Uuid::new_v4();
    let pid_a = proj_a.to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByUserId",
               "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId", "planName")
           VALUES ($1, 1, 'Billed Proj', 'billed-proj', $2, 'sub_flat_a', 'sub_metered_a', 'Growth')"#,
    )
    .bind(proj_a)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    let timeline_a = Arc::new(Mutex::new(Vec::<String>::new()));
    let billing_a = Arc::new(OrderingBillingProvider {
        pool: pool.clone(),
        project_id: proj_a,
        timeline: Arc::clone(&timeline_a),
    });
    let announcer_a = Arc::new(RecordingAccessAnnouncer::default());
    let access_relay_a = AccessChangeRelay::new();
    assert!(access_relay_a.relay_to(Arc::clone(&announcer_a) as Arc<dyn AccessChangeAnnouncer>));

    let mut reg_a = PgHookRegistry::new();
    let proj_hooks_a = ProjectHooks::with_billing_config(ProjectBillingConfig {
        billing_enabled: true,
        billing_settings: BillingSettings {
            enabled: true,
            ..BillingSettings::default()
        },
        billing_provider: Some(Arc::clone(&billing_a) as Arc<dyn BillingProvider>),
        pool: Some(pool.clone()),
        ..ProjectBillingConfig::default()
    })
    .with_access_changes(access_relay_a);
    reg_a.register("Project", Arc::new(proj_hooks_a))?;
    reg_a.register_additional(
        "Project",
        Arc::new(MarketplaceProjectDeleteSpyHooks {
            pool: pool.clone(),
            timeline: Arc::clone(&timeline_a),
            refuse_before_delete: false,
        }),
    )?;
    let pg_svc_a = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: reg_a,
            ..PgServiceConfig::default()
        },
    ));

    let inner_auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    inner_auth.add_project(ProjectAuthState {
        project_id: pid_a.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    inner_auth.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![pid_a.clone()],
            global_permissions: vec!["CurrentUser".into(), "User".into()],
        },
    );
    inner_auth.set_user_tenant_permissions(
        owner_id.to_string(),
        &pid_a,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owner_tok = inner_auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        session_id: Some("sess-del-a".into()),
        is_master_admin: false,
        exp: None,
    })?;
    let forgotten_a = Arc::new(Mutex::new(Vec::<String>::new()));
    let tracking_auth_a = Arc::new(PlanForgetTrackingAuth {
        inner: Arc::clone(&inner_auth),
        forgotten_plans: Arc::clone(&forgotten_a),
    });

    let mut state_a = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: true,
            ..CoreDomainConfig::default()
        },
        tracking_auth_a,
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state_a.records = Some(pg_svc_a);
    state_a.billing_provider = Some(billing_a);
    let app_a = build_router(Arc::new(state_a));

    let (st, body) = req_json(
        &app_a,
        Method::POST,
        &format!("/project/{proj_a}/delete-project"),
        &owner_tok,
        Some(&pid_a),
        Some(json!({ "data": { "deletionReason": "Switching provider" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");

    // Verify exact ordering: EE before_delete (row exists) -> DB DELETE -> Stripe cancel (row gone) -> EE after_delete
    assert_eq!(
        *timeline_a.lock(),
        vec![
            "ee:before_delete:project_exists=true:why=Switching provider".to_string(),
            "stripe:cancel:sub_flat_a:project_exists=false".to_string(),
            "stripe:cancel:sub_metered_a:project_exists=false".to_string(),
            "ee:after_delete".to_string(),
        ]
    );
    // Plan cache invalidated
    assert_eq!(*forgotten_a.lock(), vec![pid_a.clone()]);
    // Realtime AccessChange announced for both ProjectBlockChanged and PermissionsChanged
    let changes_a = announcer_a.changes.lock().clone();
    assert!(changes_a.contains(&AccessChange::ProjectBlockChanged {
        project_id: pid_a.clone(),
    }));
    assert!(changes_a.contains(&AccessChange::PermissionsChanged {
        user_id: None,
        project_id: Some(pid_a.clone()),
    }));

    // --- Scenario B: billing_enabled = false ---
    let proj_b = Uuid::new_v4();
    let pid_b = proj_b.to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByUserId")
           VALUES ($1, 1, 'SelfHosted Proj', 'selfhosted-proj', $2)"#,
    )
    .bind(proj_b)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    inner_auth.add_project(ProjectAuthState {
        project_id: pid_b.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    inner_auth.set_user_tenant_permissions(
        owner_id.to_string(),
        &pid_b,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let announcer_b = Arc::new(RecordingAccessAnnouncer::default());
    let access_relay_b = AccessChangeRelay::new();
    assert!(access_relay_b.relay_to(Arc::clone(&announcer_b) as Arc<dyn AccessChangeAnnouncer>));
    let mut reg_b = PgHookRegistry::new();
    reg_b.register(
        "Project",
        Arc::new(ProjectHooks::default().with_access_changes(access_relay_b)),
    )?;
    let pg_svc_b = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: reg_b,
            ..PgServiceConfig::default()
        },
    ));
    let forgotten_b = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut state_b = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        Arc::new(PlanForgetTrackingAuth {
            inner: Arc::clone(&inner_auth),
            forgotten_plans: Arc::clone(&forgotten_b),
        }),
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state_b.records = Some(pg_svc_b);
    let app_b = build_router(Arc::new(state_b));

    let (st, body) = req_json(
        &app_b,
        Method::POST,
        &format!("/project/{proj_b}/delete-project"),
        &owner_tok,
        Some(&pid_b),
        Some(json!({ "data": { "deletionReason": "Self-hosted cleanup" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(*forgotten_b.lock(), vec![pid_b.clone()]);
    assert!(announcer_b
        .changes
        .lock()
        .contains(&AccessChange::ProjectBlockChanged { project_id: pid_b }));

    // --- Scenario C: refused on_before_delete leaves project alive and NEVER cancels Stripe ---
    let proj_c = Uuid::new_v4();
    let pid_c = proj_c.to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByUserId",
               "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId")
           VALUES ($1, 1, 'Guarded Proj', 'guarded-proj', $2, 'sub_flat_c', 'sub_metered_c')"#,
    )
    .bind(proj_c)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    inner_auth.add_project(ProjectAuthState {
        project_id: pid_c.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    inner_auth.set_user_tenant_permissions(
        owner_id.to_string(),
        &pid_c,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let timeline_c = Arc::new(Mutex::new(Vec::<String>::new()));
    let billing_c = Arc::new(OrderingBillingProvider {
        pool: pool.clone(),
        project_id: proj_c,
        timeline: Arc::clone(&timeline_c),
    });
    let mut reg_c = PgHookRegistry::new();
    reg_c.register(
        "Project",
        Arc::new(ProjectHooks::with_billing_config(ProjectBillingConfig {
            billing_enabled: true,
            billing_settings: BillingSettings {
                enabled: true,
                ..BillingSettings::default()
            },
            billing_provider: Some(Arc::clone(&billing_c) as Arc<dyn BillingProvider>),
            pool: Some(pool.clone()),
            ..ProjectBillingConfig::default()
        })),
    )?;
    reg_c.register_additional(
        "Project",
        Arc::new(MarketplaceProjectDeleteSpyHooks {
            pool: pool.clone(),
            timeline: Arc::clone(&timeline_c),
            refuse_before_delete: true,
        }),
    )?;
    let pg_svc_c = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: reg_c,
            ..PgServiceConfig::default()
        },
    ));
    let mut state_c = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: true,
            ..CoreDomainConfig::default()
        },
        inner_auth,
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state_c.records = Some(pg_svc_c);
    state_c.billing_provider = Some(billing_c);
    let app_c = build_router(Arc::new(state_c));

    let (st, err_body) = req_json(
        &app_c,
        Method::POST,
        &format!("/project/{proj_c}/delete-project"),
        &owner_tok,
        Some(&pid_c),
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err_body}");
    let still_alive: bool =
        sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "Project" WHERE "_id" = $1)"#)
            .bind(proj_c)
            .fetch_one(&pool)
            .await?;
    assert!(still_alive, "refused delete must leave project row intact");
    assert_eq!(
        *timeline_c.lock(),
        vec!["ee:before_delete:project_exists=true:why=not said".to_string()],
        "Stripe cancel and after_delete must NEVER run when before_delete refuses"
    );
    let kept: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DeletedProject""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(kept, 0);

    Ok(())
}

#[derive(Debug, Default)]
struct CountingCreateBillingProvider {
    customers: AtomicUsize,
    subscriptions: AtomicUsize,
}

#[async_trait]
impl BillingProvider for CountingCreateBillingProvider {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        let n = self.customers.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(format!("cus_plan_{n}"))
    }

    async fn subscribe_to_plan(
        &self,
        _: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        let n = self.subscriptions.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(PlanSubscription {
            subscription_id: format!("sub_flat_{n}"),
            metered_subscription_id: format!("sub_metered_{n}"),
            trial_ends_at: None,
        })
    }

    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        let n = self.subscriptions.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(MeteredSubscription {
            metered_subscription_id: format!("sub_metered_{n}"),
            trial_ends_at: None,
        })
    }

    async fn is_promo_code_valid(&self, _: &str) -> Result<bool, BillingError> {
        Ok(true)
    }

    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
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

    async fn pay_invoice(&self, id: &str) -> Result<InvoicePaymentResult, BillingError> {
        Ok(InvoicePaymentResult {
            invoice_id: id.to_string(),
            status: "paid".to_string(),
        })
    }

    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(0)
    }

    async fn change_plan(
        &self,
        sub_id: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: sub_id.to_string(),
            customer_id: "cus_plan".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: None,
            collection_method: None,
        })
    }

    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Ok(())
    }

    async fn extend_trial(&self, _: &str, days: u32, now_unix: i64) -> Result<i64, BillingError> {
        Ok(now_unix + i64::from(days) * 86_400)
    }

    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Ok(Vec::new())
    }

    async fn get_subscription(&self, sub_id: &str) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: sub_id.to_string(),
            customer_id: "cus_plan".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: None,
            collection_method: None,
        })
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
        Ok("seti_plan".to_string())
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
        Err(BillingError::NotEnabled)
    }
}

/// Regression test for `#21240`: creating a `Project` through `PgService` + `ProjectHooks`
/// must enforce `@ColumnBillingAccessControl` against the new project's `paymentProviderPlanId`
/// rather than skipping the check when no `tenantid` is sent or checking the sender's prior
/// project plan, and must refuse before creating Stripe customers or subscriptions.
#[tokio::test]
async fn project_hooks_create_checks_plan_gated_columns_against_new_project_plan() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let user_id = insert_user(
        &pool,
        "plan-create-21240@example.com",
        "Plan Creator",
        false,
    )
    .await?;
    let user_str = user_id.to_string();
    let other_project = Uuid::new_v4().to_string();

    let plans = SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,99,990,3,14",
        ),
        (
            "SUBSCRIPTION_PLAN_ENTERPRISE",
            "Enterprise,price_ent_m,price_ent_y,199,1990,4,14",
        ),
    ]);
    let provider = Arc::new(CountingCreateBillingProvider::default());
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "Project",
        Arc::new(ProjectHooks::with_billing_config(ProjectBillingConfig {
            billing_enabled: true,
            billing_settings: BillingSettings {
                enabled: true,
                ..BillingSettings::default()
            },
            subscription_plans: plans,
            billing_provider: Some(Arc::clone(&provider) as Arc<dyn BillingProvider>),
            pool: Some(pool.clone()),
            ..ProjectBillingConfig::default()
        })),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            rbac: RbacEngine::new().with_billing_enabled(true),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let project_table = find_table("Project").ok_or("Project table")?;

    let make_row = |name: &str, plan_id: &str, extras: Value| -> PgRow {
        let mut row = Map::new();
        row.insert("name".to_string(), json!(name));
        row.insert("paymentProviderPlanId".to_string(), json!(plan_id));
        if let Some(map) = extras.as_object() {
            for (k, v) in map {
                row.insert(k.clone(), v.clone());
            }
        }
        row
    };

    let signed_in_user = |tenant: Option<&str>, plan: Option<PlanType>| -> InteractionProps {
        let mut props = InteractionProps::for_user(&user_str, tenant);
        props.current_plan = plan;
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: tenant.into_iter().map(str::to_string).collect(),
            global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
        });
        props
    };

    // 1. Free project with Enterprise audit logs and NO tenantid: refused with 402 before Stripe.
    let no_tenant = signed_in_user(None, None);
    let err = service
        .create(
            project_table,
            make_row(
                "Free Audit No Tenant",
                "price_free_m",
                json!({ "enableAuditLogs": true }),
            ),
            &no_tenant,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("Free project with enableAuditLogs without tenantid must fail")?;
    assert!(
        matches!(err, DbError::PaymentRequired(_)),
        "expected 402 PaymentRequired, got {err:?}"
    );
    assert_eq!(provider.customers.load(Ordering::SeqCst), 0);
    assert_eq!(provider.subscriptions.load(Ordering::SeqCst), 0);

    // 2. Free/Growth/Scale project from an existing Enterprise project's session: refused with 402
    //    before Stripe.
    let from_enterprise = signed_in_user(Some(&other_project), Some(PlanType::Enterprise));
    let err = service
        .create(
            project_table,
            make_row(
                "Free Audit From Ent",
                "price_free_m",
                json!({ "enableAuditLogs": true, "storeSystemEventsInAuditLogs": true }),
            ),
            &from_enterprise,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("Free project from Enterprise session with enableAuditLogs must fail")?;
    assert!(
        matches!(err, DbError::PaymentRequired(_)),
        "expected 402 PaymentRequired, got {err:?}"
    );
    let err = service
        .create(
            project_table,
            make_row(
                "Growth Audit Retention From Ent",
                "price_growth_m",
                json!({ "auditLogsRetentionInDays": 90 }),
            ),
            &from_enterprise,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("Growth project from Enterprise session with auditLogsRetentionInDays must fail")?;
    assert!(
        matches!(err, DbError::PaymentRequired(_)),
        "expected 402 PaymentRequired, got {err:?}"
    );
    let err = service
        .create(
            project_table,
            make_row(
                "Scale Audit From Ent",
                "price_scale_m",
                json!({ "enableAuditLogs": true }),
            ),
            &from_enterprise,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("Scale project from Enterprise session with enableAuditLogs must fail")?;
    assert!(
        matches!(err, DbError::PaymentRequired(_)),
        "expected 402 PaymentRequired, got {err:?}"
    );
    assert_eq!(provider.customers.load(Ordering::SeqCst), 0);
    assert_eq!(provider.subscriptions.load(Ordering::SeqCst), 0);

    let count_after_refusals: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Project""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(count_after_refusals, 0);

    // 3. Enterprise project created from a Free project's session: allowed (no false 402).
    let from_free = signed_in_user(Some(&other_project), Some(PlanType::Free));
    let created_ent = service
        .create(
            project_table,
            make_row(
                "Enterprise From Free Session",
                "price_ent_m",
                json!({ "enableAuditLogs": true, "auditLogsRetentionInDays": 90 }),
            ),
            &from_free,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        created_ent.record.get("enableAuditLogs"),
        Some(&json!(true))
    );
    assert_eq!(
        created_ent.record.get("planName"),
        Some(&json!("Enterprise"))
    );

    // 4. Enterprise project created from a session whose existing project plan is unknown: allowed.
    let from_unknown_plan = signed_in_user(Some(&other_project), None);
    let created_unknown = service
        .create(
            project_table,
            make_row(
                "Enterprise From Unknown Plan Session",
                "price_ent_m",
                json!({ "enableAuditLogs": true }),
            ),
            &from_unknown_plan,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        created_unknown.record.get("enableAuditLogs"),
        Some(&json!(true))
    );

    // 5. Free project with default (off) settings succeeds.
    let created_free = service
        .create(
            project_table,
            make_row(
                "Free With Defaults",
                "price_free_m",
                json!({
                    "enableAuditLogs": false,
                    "storeSystemEventsInAuditLogs": false
                }),
            ),
            &no_tenant,
            Vec::new(),
        )
        .await?;
    assert_eq!(created_free.record.get("planName"), Some(&json!("Free")));

    // 6. Master admin bypasses column billing gates on Free plan.
    let mut master = signed_in_user(None, None);
    master.is_master_admin = true;
    let created_master = service
        .create(
            project_table,
            make_row(
                "Master Admin Free Audit",
                "price_free_m",
                json!({ "enableAuditLogs": true }),
            ),
            &master,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        created_master.record.get("enableAuditLogs"),
        Some(&json!(true))
    );

    Ok(())
}

/// Deleting a project through `ProjectHooks` (soft delete and hard delete) must immediately:
/// 1. Forget cached permissions for everyone in the project (Valkey marks + in-memory),
/// 2. Announce `ProjectBlockChanged`, `SignInRulesChanged`, and `PermissionsChanged`,
/// 3. Bump `API_KEY_CACHE_GENERATION_NAMESPACE` (`"all"`) so cached API keys are rejected right
///    away even when `billing_enabled = false`,
/// 4. Reject cached MCP delegation tokens for that project right away,
/// 5. Snapshot and bump `TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE` for the project's
///    telemetry ingestion keys (surviving PostgreSQL `ON DELETE CASCADE` on hard delete) and
///    evict `ProjectAdmission`.
#[tokio::test]
async fn project_delete_invalidates_permissions_sign_in_rules_api_keys_and_ingestion_keys(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project_table = find_table("Project").ok_or("Project table missing")?;
    let shared_cache = Arc::new(LocalCacheBackend::new(256));
    let hook_cache: Arc<dyn HookCache> = shared_cache.clone();
    let cache_backend: Arc<dyn CacheBackend> = shared_cache.clone();
    let pubsub_backend: Arc<dyn PubSubBackend> = shared_cache.clone();

    let auth = Arc::new(
        PgAuthResolver::with_signing_key(
            pool.clone(),
            PgAuthSettings {
                encryption_secret: Some(ENC_SECRET.to_string()),
                billing_enabled: false,
                ..PgAuthSettings::default()
            },
            JWT_SECRET.to_string(),
        )
        .with_shared_cache(cache_backend.clone())
        .with_announcements(pubsub_backend.clone()),
    );
    let recorded_changes = Arc::new(RecordingAccessAnnouncer::default());
    let perm_relay = PermissionRefreshRelay::new();
    assert!(perm_relay.relay_to(auth.clone()));
    let access_relay = AccessChangeRelay::new();
    assert!(access_relay.relay_to(recorded_changes.clone()));

    // Wire a real ProjectHooks with HookCache + PermissionRefreshRelay + AccessChangeRelay.
    let mut registry = PgHookRegistry::new();
    registry.register(
        "Project",
        Arc::new(
            ProjectHooks::with_billing_config(ProjectBillingConfig {
                billing_enabled: false,
                cache: Some(cache_backend.clone()),
                pool: Some(pool.clone()),
                ..ProjectBillingConfig::default()
            })
            .with_permissions(perm_relay)
            .with_access_changes(access_relay)
            .with_hook_cache(Some(hook_cache)),
        ),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    // Seed Project A (for soft delete) with a User, Team, TeamMember, TeamPermission,
    // ApiKey, and TelemetryIngestionKey.
    let user_id = Uuid::new_v4();
    let project_a = Uuid::new_v4();
    let project_a_str = project_a.to_string();
    let team_a = Uuid::new_v4();
    let api_key_id = Uuid::new_v4();
    let raw_api_key = Uuid::new_v4();
    let hashed_api_key = legacy_hash_bare(&raw_api_key.to_string(), ENC_SECRET);
    let ingest_key_a_id = Uuid::new_v4();
    let raw_ingest_a = Uuid::new_v4().to_string();
    let key_secrets = KeySecrets::new(ENC_SECRET, None);
    let (enc_ingest_a, hash_ingest_a) = key_secrets.stored(&raw_ingest_a);

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'ProjDel Owner', 'projdel@example.com', 'projdel-owner')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByUserId", "isBlocked")
           VALUES ($1, 1, 'Soft Delete Proj', 'soft-del-proj', $2, false)"#,
    )
    .bind(project_a)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Owners', 'owners-a')"#,
    )
    .bind(team_a)
    .bind(project_a)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_a)
    .bind(team_a)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false, 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_a)
    .bind(team_a)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled")
           VALUES ($1, 1, $2, 'Active Key', 'active-key', NOW() + INTERVAL '30 days', $3, true)"#,
    )
    .bind(api_key_id)
    .bind(project_a)
    .bind(&hashed_api_key)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES ($1, 1, $2, 'Ingest A', $3, $4, 'Server', true)"#,
    )
    .bind(ingest_key_a_id)
    .bind(project_a)
    .bind(&enc_ingest_a)
    .bind(&hash_ingest_a)
    .execute(&pool)
    .await?;

    let telemetry_clock = TelemetryManualClock::new();
    let admission = Arc::new(ProjectAdmission::new(
        pool.clone(),
        Arc::new(BillingDisabled),
        telemetry_clock.clone(),
    ));
    let ingestion_keys = PgIngestionKeys::new(
        pool.clone(),
        key_secrets.clone(),
        Some(cache_backend.clone()),
        Some(pubsub_backend.clone()),
        admission.clone(),
        telemetry_clock.clone(),
    );

    // Warm EVERY cache before deletion.
    let mut api_key_headers = HeaderMap::new();
    api_key_headers.insert("apikey", HeaderValue::from_str(&raw_api_key.to_string())?);
    let api_props = authenticate_request(
        auth.as_ref(),
        &AuthRequestInput {
            headers: api_key_headers.clone(),
            ..AuthRequestInput::default()
        },
    )
    .await?;
    assert_eq!(api_props.tenant_id.as_deref(), Some(project_a_str.as_str()));
    assert!(auth
        .get_user_tenant_permissions(&user_id.to_string(), &project_a_str)
        .await?
        .is_some());
    assert!(auth.get_project(&project_a_str).await?.is_some());
    assert!(ingestion_keys.resolve(&raw_ingest_a).await?.is_some());
    assert!(!admission.is_project_blocked(&project_a_str).await?);

    // Soft-delete Project A through PgService + ProjectHooks.
    let mut query_a = Map::new();
    query_a.insert("_id".to_string(), json!(project_a_str));
    service
        .delete_by(
            project_table,
            DeleteBy::new(query_a, InteractionProps::root()),
        )
        .await?;

    // Forward the recorded access changes to PgAuthResolver (as Valkey Pub/Sub does on peers).
    let announced = recorded_changes.changes.lock().clone();
    assert!(
        announced.contains(&AccessChange::ProjectBlockChanged {
            project_id: project_a_str.clone()
        }),
        "expected ProjectBlockChanged in {announced:?}"
    );
    assert!(
        announced.contains(&AccessChange::SignInRulesChanged {
            project_id: Some(project_a_str.clone())
        }),
        "expected SignInRulesChanged in {announced:?}"
    );
    assert!(
        announced.contains(&AccessChange::PermissionsChanged {
            user_id: None,
            project_id: Some(project_a_str.clone())
        }),
        "expected PermissionsChanged in {announced:?}"
    );
    for change in &announced {
        auth.announce(change.clone()).await;
    }

    // Cache generation tokens must be written for both API keys and telemetry ingestion keys.
    let api_gen_key = format_cache_key(API_KEY_CACHE_GENERATION_NAMESPACE, "all");
    assert!(
        cache_backend.get(&api_gen_key).await?.is_some(),
        "expected API_KEY_CACHE_GENERATION_NAMESPACE bump"
    );
    let ingest_gen_a = format_cache_key(
        TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE,
        &ingest_key_a_id.to_string().to_ascii_lowercase(),
    );
    assert!(
        cache_backend.get(&ingest_gen_a).await?.is_some(),
        "expected TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE bump on soft delete"
    );

    // Cached API key is rejected immediately (0s elapsed, billing_enabled = false).
    let api_err = authenticate_request(
        auth.as_ref(),
        &AuthRequestInput {
            headers: api_key_headers,
            ..AuthRequestInput::default()
        },
    )
    .await
    .err()
    .ok_or("soft-deleted project's API key must be rejected immediately")?;
    assert_eq!(api_err.http_status(), 400);

    // Cached project standing is evicted immediately -> MCP delegation also rejected immediately.
    assert!(auth.get_project(&project_a_str).await?.is_none());
    let mcp_resolver = InMemoryAuthResolver::new(JWT_SECRET);
    mcp_resolver.set_user_tenant_permissions(
        user_id.to_string(),
        &project_a_str,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        vec![team_a.to_string()],
    );
    mcp_resolver.add_mcp_token(
        "mcp-deleted-a",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "claude".into(),
            client_name: "Claude".into(),
            user_id: user_id.to_string(),
            project_id: project_a_str.clone(),
            can_write: true,
        },
    );
    let mut mcp_headers = HeaderMap::new();
    mcp_headers.insert(
        HEADER_MCP_DELEGATION,
        HeaderValue::from_static("mcp-deleted-a"),
    );
    let mcp_err = authenticate_request(
        &mcp_resolver,
        &AuthRequestInput {
            headers: mcp_headers,
            ..AuthRequestInput::default()
        },
    )
    .await
    .err()
    .ok_or("deleted project's MCP delegation token must be rejected")?;
    assert_eq!(mcp_err.http_status(), 401);

    // Telemetry ingestion key and ProjectAdmission are evicted and rejected immediately (0s).
    assert!(admission.is_project_blocked(&project_a_str).await?);
    assert!(matches!(
        admission.admit(&project_a_str).await,
        Err(IngestionKeyError::ProjectBlocked(_))
    ));
    assert!(ingestion_keys.resolve(&raw_ingest_a).await?.is_none());

    // Now test HARD DELETE of Project B: Postgres ON DELETE CASCADE removes TelemetryIngestionKey
    // before on_hard_delete_success runs, so on_before_delete MUST have snapshotted the key ID.
    let project_b = Uuid::new_v4();
    let project_b_str = project_b.to_string();
    let ingest_key_b_id = Uuid::new_v4();
    let raw_ingest_b = Uuid::new_v4().to_string();
    let (enc_ingest_b, hash_ingest_b) = key_secrets.stored(&raw_ingest_b);

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdByUserId", "isBlocked")
           VALUES ($1, 1, 'Hard Delete Proj', 'hard-del-proj', $2, false)"#,
    )
    .bind(project_b)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES ($1, 1, $2, 'Ingest B', $3, $4, 'Server', true)"#,
    )
    .bind(ingest_key_b_id)
    .bind(project_b)
    .bind(&enc_ingest_b)
    .bind(&hash_ingest_b)
    .execute(&pool)
    .await?;

    assert!(ingestion_keys.resolve(&raw_ingest_b).await?.is_some());
    let mut query_b = Map::new();
    query_b.insert("_id".to_string(), json!(project_b_str));
    service
        .hard_delete_by(
            project_table,
            DeleteBy::new(query_b, InteractionProps::root()),
        )
        .await?;

    let ingest_gen_b = format_cache_key(
        TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE,
        &ingest_key_b_id.to_string().to_ascii_lowercase(),
    );
    assert!(
        cache_backend.get(&ingest_gen_b).await?.is_some(),
        "expected TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE bump after hard delete cascade"
    );
    assert!(ingestion_keys.resolve(&raw_ingest_b).await?.is_none());
    assert!(admission.is_project_blocked(&project_b_str).await?);
    Ok(())
}
