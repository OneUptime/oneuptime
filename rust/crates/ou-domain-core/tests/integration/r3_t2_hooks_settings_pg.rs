//! Live PostgreSQL, Valkey, and HTTP regression tests for Audit Round 3 Track 2 Wave 1C:
//! - `#16551` (`R3-T2-09`): Cross-tenant & cross-label metadata oracle across all 6 connection `on_before_update` hooks.
//! - `#16552` (`R3-T2-10`): `UserNotificationMethodAdminAPI` human-session gate, active-member check, all 10 channel tables, `allowUnverifiedAdminPhoneNotifications` on PUT, `PgService` delete/cascade, owner security emails, and audit logs.
//! - `#16553` (`R3-T2-11`): `CustomNotificationChannelHooks::on_before_update` partial updates preserve `addedToEveryonesRulesAt` and do not enqueue duplicate fan-out jobs.
//! - `#16557` (`R3-T2-15`): `project-can-send` health & non-fallback Twilio rule on Cloud & self-hosted, `project-products` `neededPlans`, and `telemetry-ingestion-budget` live team/label Valkey counters.
//! - `#16559` (`R3-T2-17`): `POST /global-config/call-and-sms-gateway/test` returns `responseStatusCode` (200 or `null`).
//! - `#16560` (`R3-T2-18`): `CloudConnectionHooks::on_create_success` companion telemetry `Service`, multi-recipient `financeAccountingEmail`, and master-admin `POST /notification/recharge`.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::post as axum_post;
use axum::Router;
use chrono::{DateTime, Timelike, Utc};
use fred::interfaces::{KeysInterface, LuaInterface};
use http_body_util::BodyExt;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
};
use ou_billing::{
    BillingError, BillingProvider, BillingSubscription, ChangePlanOutcome, ChangePlanRequest,
    ExtendTrialRequest, Invoice, InvoiceCharge, InvoiceEmailOptions, InvoicePaymentResult,
    MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions, NewCustomer, PaymentMethod,
    PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec,
    SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    RecordingAuditEmitter, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_domain_core::cloud_parity::ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB;
use ou_domain_core::hooks::register_model_hooks;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_telemetry::{budget_day_key, compute_budget_day};
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const JWT_SECRET: &str = "r3-t2-hooks-settings-pg-jwt-secret";
const ENC_SECRET: &str = "r3-t2-hooks-settings-pg-encryption-secret-32";
const HSET_LUA: &str = "return redis.call('HSET', KEYS[1], unpack(ARGV))";

fn pg_service(
    pool: &PgPool,
    audit_emitter: Option<Arc<RecordingAuditEmitter>>,
) -> TestResult<Arc<PgService>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: ENC_SECRET.to_string(),
            audit_emitter: audit_emitter.map(|a| a as Arc<dyn ou_db_pg::AuditEmitter>),
            ..PgServiceConfig::default()
        },
    )))
}

fn json_map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn owner_props(project_id: Uuid, user_id: Uuid) -> InteractionProps {
    let pid = project_id.to_string();
    let uid = user_id.to_string();
    let mut tenant_map = HashMap::new();
    tenant_map.insert(
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    InteractionProps {
        tenant_id: Some(pid.clone()),
        user_id: Some(uid),
        user_type: UserType::User,
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![pid],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        }),
        user_tenant_access_permission: tenant_map,
        current_plan: Some(PlanType::Enterprise),
        ..InteractionProps::default()
    }
}

fn label_scoped_props(project_id: Uuid, user_id: Uuid, label_id: Uuid) -> InteractionProps {
    let pid = project_id.to_string();
    let uid = user_id.to_string();
    let mut tenant_map = HashMap::new();
    tenant_map.insert(
        pid.clone(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("CloudAdmin").with_labels([label_id.to_string()])
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    InteractionProps {
        tenant_id: Some(pid.clone()),
        user_id: Some(uid),
        user_type: UserType::User,
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![pid],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        }),
        user_tenant_access_permission: tenant_map,
        current_plan: Some(PlanType::Enterprise),
        ..InteractionProps::default()
    }
}

async fn seed_project(pool: &PgPool, name: &str, plan_name: Option<&str>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "planName", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("proj-{}", id.simple()))
    .bind(plan_name)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_user(pool: &PgPool, name: &str, email: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, true, 1, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("user-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_team_member(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
    user_id: Uuid,
    accepted: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .bind(accepted)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn send_http(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    api_key: Option<&str>,
    project_id: Option<Uuid>,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(pid) = project_id {
        builder = builder.header(HEADER_PROJECT_ID, pid.to_string());
    }
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(key) = api_key {
        builder = builder.header("apikey", key);
    }
    let req = match body {
        Some(val) => builder
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&val)?))?,
        None => builder.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

#[derive(Debug, Default)]
struct CapturedMail(Mutex<Vec<EmailMessage>>);

#[derive(Debug)]
struct CaptureTransport(Arc<CapturedMail>);

#[async_trait]
impl MailTransport for CaptureTransport {
    fn provider_name(&self) -> &'static str {
        "CaptureTransport"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for CaptureTransport {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(CaptureTransport(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(CaptureTransport(Arc::clone(&self.0)))
    }
}

fn capture_mail_service(pool: &PgPool, outbox: &Arc<CapturedMail>) -> Arc<MailService> {
    let store = PgEmailStore::new(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENC_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )));
    Arc::new(MailService::new(
        Arc::new(store),
        Arc::new(CaptureTransport(Arc::clone(outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.test/admin".to_string(),
    ))
}

#[derive(Debug, Default)]
struct RecordingRechargeBilling {
    recorded_recipients: Mutex<Vec<Vec<String>>>,
    charged_amounts: Mutex<Vec<f64>>,
}

#[async_trait]
impl BillingProvider for RecordingRechargeBilling {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Ok("cus_test".to_string())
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
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_plan_full(
        &self,
        _: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn extend_trial(&self, _: &str, _: u32, now_unix: i64) -> Result<i64, BillingError> {
        Ok(now_unix)
    }
    async fn extend_trial_to_date(&self, _: ExtendTrialRequest<'_>) -> Result<(), BillingError> {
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
            customer_id: "cus_test".to_string(),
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
        Ok("seti_secret".to_string())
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
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.charged_amounts.lock().push(charge.amount_in_usd);
        Ok(())
    }
    async fn generate_invoice_and_charge_customer_with_email(
        &self,
        charge: InvoiceCharge<'_>,
        email: Option<InvoiceEmailOptions<'_>>,
    ) -> Result<(), BillingError> {
        self.charged_amounts.lock().push(charge.amount_in_usd);
        if let Some(opts) = email {
            self.recorded_recipients.lock().push(
                opts.recipient_emails
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            );
        }
        Ok(())
    }
}

/// `#16551` (`R3-T2-09`): All 6 connection `on_before_update` hooks must use caller-scoped
/// `find_rows_and_hold_update_to_them` so cross-tenant and cross-label callers never trigger
/// provider/org/tenant/oauth validation errors that leak victim connection metadata.
#[tokio::test]
async fn r3_t2_09_connection_hooks_block_cross_tenant_and_cross_label_oracles() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let svc = pg_service(&pool, None)?;
    let proj_a = seed_project(&pool, "Tenant A", Some("Enterprise")).await?;
    let proj_b = seed_project(&pool, "Tenant B", Some("Enterprise")).await?;
    let user_a = seed_user(&pool, "Alice", "alice@a.test").await?;
    let user_b = seed_user(&pool, "Bob", "bob@b.test").await?;
    let props_a = owner_props(proj_a, user_a);
    let props_b = owner_props(proj_b, user_b);
    let root = InteractionProps::root();

    // Seed all 6 connection types inside Project B.
    let cloud_tbl = find_table("CloudConnection").ok_or("CloudConnection")?;
    let cloud_b = svc
        .create(
            cloud_tbl,
            json_map(json!({
                "projectId": proj_b.to_string(),
                "name": "B AWS",
                "provider": "aws",
                "config": { "roleArn": "arn:aws:iam::123456789012:role/oneuptime-ro" },
                "secrets": {}
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let cloud_b_id = Uuid::parse_str(
        cloud_b
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("id")?,
    )?;

    let meraki_tbl =
        find_table("NetworkControllerConnection").ok_or("NetworkControllerConnection")?;
    let meraki_b = svc
        .create(
            meraki_tbl,
            json_map(json!({
                "projectId": proj_b.to_string(),
                "name": "B Meraki",
                "provider": "meraki",
                "config": { "organizationId": "org-secret-42", "region": "global" },
                "secrets": { "apiKey": "meraki-key-123" }
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let meraki_b_id = Uuid::parse_str(
        meraki_b
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("id")?,
    )?;

    let mdm_tbl = find_table("DeviceManagementConnection").ok_or("DeviceManagementConnection")?;
    let mdm_b = svc
        .create(
            mdm_tbl,
            json_map(json!({
                "projectId": proj_b.to_string(),
                "name": "B Esper",
                "provider": "esper",
                "config": { "tenant": "secret-tenant", "readIntervalInMinutes": 15 },
                "secrets": { "apiKey": "esper-key-123" }
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let mdm_b_id = Uuid::parse_str(
        mdm_b
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("id")?,
    )?;

    let llm_tbl = find_table("LlmObservabilityConnection").ok_or("LlmObservabilityConnection")?;
    let llm_b = svc
        .create(
            llm_tbl,
            json_map(json!({
                "projectId": proj_b.to_string(),
                "name": "B OpenAI",
                "provider": "openai",
                "config": { "baseUrl": "https://api.openai.com" },
                "secrets": { "apiKey": "sk-test-123" }
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let llm_b_id = Uuid::parse_str(
        llm_b
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("id")?,
    )?;

    let export_tbl = find_table("AuditLogExport").ok_or("AuditLogExport")?;
    let export_b = svc
        .create(
            export_tbl,
            json_map(json!({
                "projectId": proj_b.to_string(),
                "name": "B S3",
                "destinationType": "s3",
                "config": { "bucket": "b-audit" },
                "secrets": { "secretAccessKey": "s3-secret" }
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let export_b_id = Uuid::parse_str(
        export_b
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("id")?,
    )?;

    let video_tbl = find_table("VideoCallConnection").ok_or("VideoCallConnection")?;
    let video_b = svc
        .create(
            video_tbl,
            json_map(json!({
                "projectId": proj_b.to_string(),
                "name": "B Zoom",
                "provider": "Zoom",
                "authMethod": "oauth",
                "config": {},
                "secrets": { "accessToken": "zoom-tok" }
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let video_b_id = Uuid::parse_str(
        video_b
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("id")?,
    )?;

    // Project A probing Project B's connections must NEVER trigger validation/provider/org/oauth
    // errors (which would act as a cross-tenant metadata oracle).
    let cloud_probe = svc
        .update_by(
            cloud_tbl,
            UpdateBy::by_id(
                cloud_b_id,
                json_map(json!({ "provider": "azure" })),
                props_a.clone(),
            ),
        )
        .await;
    assert!(
        !matches!(&cloud_probe, Err(DbError::BadData(msg)) if msg.contains("cannot be changed")),
        "cross-tenant CloudConnection probe leaked provider: {cloud_probe:?}"
    );
    let cloud_cfg_probe = svc
        .update_by(
            cloud_tbl,
            UpdateBy::by_id(
                cloud_b_id,
                json_map(json!({ "config": { "roleArn": "not-an-arn" } })),
                props_a.clone(),
            ),
        )
        .await?;
    assert_eq!(cloud_cfg_probe, 0);

    let meraki_probe = svc
        .update_by(
            meraki_tbl,
            UpdateBy::by_id(
                meraki_b_id,
                json_map(
                    json!({ "config": { "organizationId": "different-org", "region": "canada" } }),
                ),
                props_a.clone(),
            ),
        )
        .await?;
    assert_eq!(meraki_probe, 0);

    let mdm_probe = svc
        .update_by(
            mdm_tbl,
            UpdateBy::by_id(
                mdm_b_id,
                json_map(json!({ "config": { "tenant": "different-tenant" } })),
                props_a.clone(),
            ),
        )
        .await?;
    assert_eq!(mdm_probe, 0);

    let llm_probe = svc
        .update_by(
            llm_tbl,
            UpdateBy::by_id(
                llm_b_id,
                json_map(json!({ "config": { "baseUrl": "http://127.0.0.1/bad" } })),
                props_a.clone(),
            ),
        )
        .await?;
    assert_eq!(llm_probe, 0);

    let export_probe = svc
        .update_by(
            export_tbl,
            UpdateBy::by_id(
                export_b_id,
                json_map(json!({ "config": { "endpoint": "http://169.254.169.254/bad" } })),
                props_a.clone(),
            ),
        )
        .await?;
    assert_eq!(export_probe, 0);

    let video_probe = svc
        .update_by(
            video_tbl,
            UpdateBy::by_id(
                video_b_id,
                json_map(json!({ "secrets": { "accessToken": "hijack" } })),
                props_a.clone(),
            ),
        )
        .await?;
    assert_eq!(video_probe, 0);

    // Cross-label oracle check inside Project A: Label A caller updating Label B CloudConnection.
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();
    for (lid, lname) in [(label_a, "team-a"), (label_b, "team-b")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '#112233', 1, NOW(), NOW())"#,
        )
        .bind(lid)
        .bind(proj_a)
        .bind(lname)
        .bind(format!("{lname}-{}", lid.simple()))
        .execute(&pool)
        .await?;
    }
    let cloud_a_labeled = svc
        .create(
            cloud_tbl,
            json_map(json!({
                "projectId": proj_a.to_string(),
                "name": "A Labeled AWS",
                "provider": "aws",
                "config": { "roleArn": "arn:aws:iam::222222222222:role/oneuptime-ro" },
                "secrets": {},
                "labels": [{ "_id": label_b.to_string() }]
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let cloud_a_id = Uuid::parse_str(
        cloud_a_labeled
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("id")?,
    )?;
    let label_a_props = label_scoped_props(proj_a, user_a, label_a);
    let label_probe = svc
        .update_by(
            cloud_tbl,
            UpdateBy::by_id(
                cloud_a_id,
                json_map(json!({ "config": { "roleArn": "invalid-arn" } })),
                label_a_props,
            ),
        )
        .await?;
    assert_eq!(label_probe, 0);

    // Sanity check: Project B's own owner CAN update its own connection and DOES get validation errors.
    let own_bad_org = svc
        .update_by(
            meraki_tbl,
            UpdateBy::by_id(
                meraki_b_id,
                json_map(json!({ "config": { "organizationId": "different-org" } })),
                props_b,
            ),
        )
        .await;
    assert!(
        matches!(own_bad_org, Err(DbError::BadData(ref m)) if m.contains("Meraki organization")),
        "owner should still get validation error on own connection: {own_bad_org:?}"
    );
    Ok(())
}

/// `#16552` (`R3-T2-10`): `UserNotificationMethodAdminAPI` rejects Project API keys on all 6
/// routes, rejects departed target users on all 6 routes, handles all 10 channel tables in LIST,
/// deletion-impact, and DELETE (via `PgService`), honors `allowUnverifiedAdminPhoneNotifications`
/// on PUT, sends owner security emails, and records audit log entries without the addresses
/// (`#17240`).
#[tokio::test]
async fn r3_t2_10_user_notification_method_admin_security_10_channels_and_audit() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let audit = Arc::new(RecordingAuditEmitter::default());
    let records = pg_service(&pool, Some(Arc::clone(&audit)))?;
    let outbox = Arc::new(CapturedMail::default());
    let mail = capture_mail_service(&pool, &outbox);

    let project = seed_project(&pool, "OnCall Corp", Some("Enterprise")).await?;
    let owner_uid = seed_user(&pool, "Owner Admin", "owner@oncall.test").await?;
    let target_uid = seed_user(&pool, "Target Responder", "responder@oncall.test").await?;
    let departed_uid = seed_user(&pool, "Former Member", "former@oncall.test").await?;

    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Responders', $3, 1, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project)
    .bind(format!("team-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    seed_team_member(&pool, project, team_id, owner_uid, true).await?;
    seed_team_member(&pool, project, team_id, target_uid, true).await?;
    seed_team_member(&pool, project, team_id, departed_uid, false).await?;

    // Configure self-hosted SMTP + allowUnverifiedAdminPhoneNotifications = true on GlobalConfig.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "allowUnverifiedAdminPhoneNotifications",
             "smtpFromEmail", "smtpFromName", "smtpHost", "smtpPort", "createdAt", "updatedAt")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, true,
             'noreply@oncall.test', 'OneUptime', 'smtp.oncall.test', 587, NOW(), NOW())"#,
    )
    .execute(&pool)
    .await?;

    // Seed all 10 channel tables for target_uid + one SMS row for departed_uid.
    let email_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'responder@oncall.test', '000000', true, 1, NOW(), NOW())"#,
    )
    .bind(email_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let sms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "isAddedByAdmin", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, '+14155551111', '000000', false, true, 1, NOW(), NOW())"#,
    )
    .bind(sms_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let departed_sms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, '+14155559999', '000000', false, 1, NOW(), NOW())"#,
    )
    .bind(departed_sms_id)
    .bind(project)
    .bind(departed_uid)
    .execute(&pool)
    .await?;
    let call_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, '+14155552222', '000000', true, 1, NOW(), NOW())"#,
    )
    .bind(call_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let wa_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserWhatsApp" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, '+14155553333', '000000', true, 1, NOW(), NOW())"#,
    )
    .bind(wa_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let push_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceName", "deviceToken", "deviceType", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Work iPhone', 'secret-push-token-xyz', 'iOS', true, 1, NOW(), NOW())"#,
    )
    .bind(push_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let tg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserTelegram" ("_id", "projectId", "userId", "telegramChatId", "telegramUserHandle", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, '99887766', '@responder_tg', '000000', true, 1, NOW(), NOW())"#,
    )
    .bind(tg_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let slack_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSlack" ("_id", "projectId", "userId", "slackUserId", "slackUserName", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'U_SECRET_SLACK', 'resp_slack', true, 1, NOW(), NOW())"#,
    )
    .bind(slack_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let teams_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserMicrosoftTeams" ("_id", "projectId", "userId", "microsoftTeamsUserId", "microsoftTeamsUserName", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'AAD_SECRET_TEAMS', 'Resp Teams', true, 1, NOW(), NOW())"#,
    )
    .bind(teams_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let mm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserMattermost" ("_id", "projectId", "userId", "mattermostUserId", "mattermostUserName", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'MM_SECRET_ID', 'resp_mm', true, 1, NOW(), NOW())"#,
    )
    .bind(mm_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;
    let webhook_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "projectId", "userId", "name", "webhookUrl", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Pager Hook', 'https://hooks.example.test/bearer-secret-token', 1, NOW(), NOW())"#,
    )
    .bind(webhook_id)
    .bind(project)
    .bind(target_uid)
    .execute(&pool)
    .await?;

    // Seed a UserNotificationRule pointing at UserPush so deletion-impact & DELETE cascade are verified.
    let push_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "notifyAfterMinutes", "userPushId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'When incident is created', 0, $4, 1, NOW(), NOW())"#,
    )
    .bind(push_rule_id)
    .bind(project)
    .bind(target_uid)
    .bind(push_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner_uid.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_uid.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_uid.to_string(),
        session_id: Some("sess-owner".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let api_key_uuid = Uuid::new_v4();
    let api_key_str = api_key_uuid.to_string();
    resolver.add_project_api_key(
        api_key_uuid,
        project.to_string(),
        api_key_uuid.to_string(),
        "Admin API Key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );

    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENC_SECRET.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        resolver,
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state.records = Some(Arc::clone(&records));
    state.mail = Some(mail);
    let app = build_router(Arc::new(state));

    // 1. Project API keys MUST be rejected across all 6 routes (human session required).
    let api_key_routes = [
        (
            Method::GET,
            format!("/api/user-notification-method-admin/user/{target_uid}"),
            None,
        ),
        (
            Method::POST,
            format!("/api/user-notification-method-admin/user/{target_uid}"),
            Some(json!({ "methodType": "SMS", "value": "+14155550199" })),
        ),
        (
            Method::GET,
            format!(
                "/api/user-notification-method-admin/user/{target_uid}/Push/{push_id}/deletion-impact"
            ),
            None,
        ),
        (
            Method::POST,
            format!(
                "/api/user-notification-method-admin/user/{target_uid}/SMS/{sms_id}/resend-verification-code"
            ),
            None,
        ),
        (
            Method::PUT,
            format!("/api/user-notification-method-admin/user/{target_uid}/SMS/{sms_id}"),
            Some(json!({ "value": "+14155550299" })),
        ),
        (
            Method::DELETE,
            format!("/api/user-notification-method-admin/user/{target_uid}/Push/{push_id}"),
            None,
        ),
    ];
    for (method, path, body) in api_key_routes {
        let (st, _) = send_http(
            &app,
            method.clone(),
            &path,
            None,
            Some(&api_key_str),
            Some(project),
            body,
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Project API key must be rejected on {method} {path}"
        );
    }

    // 2. Departed / unaccepted target users MUST be rejected on all 6 routes.
    let departed_routes = [
        (
            Method::GET,
            format!("/api/user-notification-method-admin/user/{departed_uid}"),
            None,
        ),
        (
            Method::POST,
            format!("/api/user-notification-method-admin/user/{departed_uid}"),
            Some(json!({ "methodType": "SMS", "value": "+14155550188" })),
        ),
        (
            Method::GET,
            format!(
                "/api/user-notification-method-admin/user/{departed_uid}/SMS/{departed_sms_id}/deletion-impact"
            ),
            None,
        ),
        (
            Method::POST,
            format!(
                "/api/user-notification-method-admin/user/{departed_uid}/SMS/{departed_sms_id}/resend-verification-code"
            ),
            None,
        ),
        (
            Method::PUT,
            format!(
                "/api/user-notification-method-admin/user/{departed_uid}/SMS/{departed_sms_id}"
            ),
            Some(json!({ "value": "+14155550177" })),
        ),
        (
            Method::DELETE,
            format!(
                "/api/user-notification-method-admin/user/{departed_uid}/SMS/{departed_sms_id}"
            ),
            None,
        ),
    ];
    for (method, path, body) in departed_routes {
        let (st, _) = send_http(
            &app,
            method.clone(),
            &path,
            Some(&owner_jwt),
            None,
            Some(project),
            body,
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "departed user target must be rejected on {method} {path}"
        );
    }

    // 3. LIST returns all 10 channels with masked identifiers and zero raw secret leakage.
    let (st, listed) = send_http(
        &app,
        Method::GET,
        &format!("/api/user-notification-method-admin/user/{target_uid}"),
        Some(&owner_jwt),
        None,
        Some(project),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{listed}");
    let methods = listed["methods"].as_array().ok_or("methods array")?;
    assert_eq!(methods.len(), 10, "expected all 10 channels: {listed}");
    let listed_text = listed.to_string();
    for secret in [
        "secret-push-token-xyz",
        "99887766",
        "U_SECRET_SLACK",
        "AAD_SECRET_TEAMS",
        "MM_SECRET_ID",
        "bearer-secret-token",
    ] {
        assert!(!listed_text.contains(secret), "leaked secret {secret}");
    }
    let webhook_view = methods
        .iter()
        .find(|m| m["methodType"] == "Webhook")
        .ok_or("Webhook view")?;
    assert_eq!(webhook_view["isVerified"], true);
    assert_eq!(webhook_view["isAdminAddable"], false);

    // 4. Deletion impact works on Push, Slack, Microsoft Teams, and Webhook.
    let (st, push_impact) = send_http(
        &app,
        Method::GET,
        &format!(
            "/api/user-notification-method-admin/user/{target_uid}/Push/{push_id}/deletion-impact"
        ),
        Some(&owner_jwt),
        None,
        Some(project),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{push_impact}");
    assert_eq!(push_impact["rulesDeletedCount"], 1);
    assert_eq!(push_impact["coverageLostCount"], 1);
    assert_eq!(push_impact["verifiedMethodCountAfterDeletion"], 9);
    assert_eq!(push_impact["reachability"], "Reachable");

    // 5a. POST rejects non-addable channels (Push/Webhook) and creates SMS cleanly via PgService.
    let (st, _) = send_http(
        &app,
        Method::POST,
        &format!("/api/user-notification-method-admin/user/{target_uid}"),
        Some(&owner_jwt),
        None,
        Some(project),
        Some(json!({ "methodType": "Push", "value": "device-name" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, added_sms) = send_http(
        &app,
        Method::POST,
        &format!("/api/user-notification-method-admin/user/{target_uid}"),
        Some(&owner_jwt),
        None,
        Some(project),
        Some(json!({ "methodType": "SMS", "value": "+14155556666" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{added_sms}");
    assert_eq!(added_sms["isUsableUnverified"], true);
    assert_eq!(added_sms["isAddedByAdmin"], true);

    // 5b. PUT honors allowUnverifiedAdminPhoneNotifications = true (usable unverified, no code sent).
    let (st, updated_sms) = send_http(
        &app,
        Method::PUT,
        &format!("/api/user-notification-method-admin/user/{target_uid}/SMS/{sms_id}"),
        Some(&owner_jwt),
        None,
        Some(project),
        Some(json!({ "value": "+14155557777" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{updated_sms}");
    assert_eq!(updated_sms["isUsableUnverified"], true);
    let sent_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "verificationCodeSentAt" FROM "UserSMS" WHERE "_id" = $1"#)
            .bind(sms_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        sent_at.is_none(),
        "PUT with allowUnverifiedAdminPhoneNotifications must skip verification code dispatch"
    );

    // 6. DELETE on Push, Slack, and Webhook succeeds through PgService and cascades UserNotificationRule.
    for (mtype, mid) in [
        ("Push", push_id),
        ("Slack", slack_id),
        ("Webhook", webhook_id),
    ] {
        let (st, _) = send_http(
            &app,
            Method::DELETE,
            &format!("/api/user-notification-method-admin/user/{target_uid}/{mtype}/{mid}"),
            Some(&owner_jwt),
            None,
            Some(project),
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "DELETE {mtype}");
    }
    let active_push_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "UserNotificationRule"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(push_rule_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        active_push_rules, 0,
        "deleting UserPush via admin API must cascade-delete referencing UserNotificationRule"
    );
    let active_pushes: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "UserPush"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(push_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(active_pushes, 0);

    // 7. The owner is told of each by email.
    let sent_emails = outbox.0.lock().clone();
    assert!(
        sent_emails.len() >= 5,
        "expected owner security emails on ADD + UPDATE + 3 DELETEs, got {}",
        sent_emails.len()
    );
    assert!(sent_emails.iter().all(|m| m.to == "responder@oncall.test"));

    // 8. An email address is added, changed and removed; its owner adds a webhook of their own.
    let methods = format!("/api/user-notification-method-admin/user/{target_uid}");
    let (st, added_email) = send_http(
        &app,
        Method::POST,
        &methods,
        Some(&owner_jwt),
        None,
        Some(project),
        Some(json!({ "methodType": "Email", "value": "pager@oncall.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{added_email}");
    let method_id = |view: &Value| Uuid::parse_str(view["methodId"].as_str().unwrap_or_default());
    let added_email_id = method_id(&added_email)?;
    let added_email_path = format!("{methods}/Email/{added_email_id}");
    for (method, body) in [
        (Method::PUT, Some(json!({ "value": "other@oncall.test" }))),
        (Method::DELETE, None),
    ] {
        let (st, answer) = send_http(
            &app,
            method.clone(),
            &added_email_path,
            Some(&owner_jwt),
            None,
            Some(project),
            body,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{method}: {answer}");
    }
    records
        .create(
            find_table("UserWebhook").ok_or("UserWebhook")?,
            json_map(json!({
                "projectId": project.to_string(),
                "userId": target_uid.to_string(),
                "name": "Mine",
                "webhookUrl": "https://hooks.example.com/mine",
            })),
            &owner_props(project, target_uid),
            Vec::new(),
        )
        .await?;

    // 9. The audit log holds what the administrator did (#17240): a method that was added is a
    // create, one that was changed a delete and a create, one that is gone a delete.
    let events = audit.events();
    let entries: Vec<(&str, &str, Uuid)> = events
        .iter()
        .map(|it| {
            let id = Uuid::parse_str(&it.record_id)?;
            Ok((it.table_name.as_str(), it.operation.as_str(), id))
        })
        .collect::<TestResult<_>>()?;
    assert_eq!(
        entries,
        [
            ("UserSMS", "create", method_id(&added_sms)?),
            ("UserSMS", "delete", sms_id),
            ("UserSMS", "create", sms_id),
            ("UserPush", "delete", push_id),
            ("UserSlack", "delete", slack_id),
            ("UserWebhook", "delete", webhook_id),
            ("UserEmail", "create", added_email_id),
            ("UserEmail", "delete", added_email_id),
            ("UserEmail", "create", added_email_id),
            ("UserEmail", "delete", added_email_id),
        ]
    );
    assert!(audit.updates().is_empty());
    let (by, in_project) = (Some(owner_uid.to_string()), Some(project.to_string()));
    assert!(events
        .iter()
        .all(|it| it.user_id == by && it.tenant_id == in_project));
    // What is gone is told by whose it was and whether it was verified, never by its address.
    let gone: Vec<Value> = audit
        .deletes()
        .into_iter()
        .map(|(_, facts)| Value::Object(facts))
        .collect();
    let facts = |id: Uuid, was_verified: bool| {
        json!({
            "_id": id.to_string(),
            "projectId": project.to_string(),
            "userId": target_uid.to_string(),
            "isVerified": was_verified,
        })
    };
    assert_eq!(
        gone,
        [
            facts(sms_id, false),
            facts(push_id, true),
            facts(slack_id, true),
            facts(webhook_id, true),
            facts(added_email_id, false),
            facts(added_email_id, false),
        ]
    );
    Ok(())
}

/// `#16553` (`R3-T2-11`): Partial updates of `secret`/`name` on HTTP and MQTT
/// `CustomNotificationChannel` rows with `isEnabled = true, pageEveryoneByDefault = true`
/// succeed without `400`, preserve `addedToEveryonesRulesAt`, and do not enqueue duplicate
/// `AddCustomChannelToEveryonesRules` jobs.
#[tokio::test]
async fn r3_t2_11_custom_notification_channel_partial_updates_preserve_fanout() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let svc = pg_service(&pool, None)?;
    let table = find_table("CustomNotificationChannel").ok_or("CustomNotificationChannel")?;
    let root = InteractionProps::root();

    let http_row = svc
        .create(
            table,
            json_map(json!({
                "name": "HTTP Ops Relay",
                "transport": "http",
                "webhookUrl": "https://relay.example.test/page",
                "secret": "initial-secret-1",
                "isEnabled": true,
                "pageEveryoneByDefault": true
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let http_id = Uuid::parse_str(
        http_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("http id")?,
    )?;

    let mqtt_row = svc
        .create(
            table,
            json_map(json!({
                "name": "MQTT Ops Broker",
                "transport": "mqtt",
                "mqttBrokerUrl": "mqtts://broker.example.test:8883",
                "mqttTopicTemplate": "oneuptime/pages/{{event}}",
                "mqttClientCertPem": "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----",
                "mqttClientKeyPem": "-----BEGIN PRIVATE KEY-----\nTEST\n-----END PRIVATE KEY-----",
                "secret": "initial-mqtt-secret",
                "isEnabled": true,
                "pageEveryoneByDefault": true
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let mqtt_id = Uuid::parse_str(
        mqtt_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("mqtt id")?,
    )?;

    // Mark both channels as already fanned out and clear create-time jobs.
    sqlx::query(
        r#"UPDATE "CustomNotificationChannel"
           SET "addedToEveryonesRulesAt" = NOW()
           WHERE "_id" = ANY($1)"#,
    )
    .bind(vec![http_id, mqtt_id])
    .execute(&pool)
    .await?;
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;

    // Partial secret & name updates must succeed on both HTTP and MQTT channels.
    assert_eq!(
        svc.update_by(
            table,
            UpdateBy::by_id(
                http_id,
                json_map(json!({ "secret": "rotated-http-secret" })),
                root.clone()
            ),
        )
        .await?,
        1
    );
    assert_eq!(
        svc.update_by(
            table,
            UpdateBy::by_id(
                mqtt_id,
                json_map(json!({ "secret": "rotated-mqtt-secret" })),
                root.clone()
            ),
        )
        .await?,
        1
    );
    assert_eq!(
        svc.update_by(
            table,
            UpdateBy::by_id(
                http_id,
                json_map(json!({ "name": "HTTP Ops Relay Renamed" })),
                root.clone()
            ),
        )
        .await?,
        1
    );

    // addedToEveryonesRulesAt must be preserved and 0 duplicate fan-out jobs enqueued.
    for cid in [http_id, mqtt_id] {
        let added_at: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "addedToEveryonesRulesAt" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
        )
        .bind(cid)
        .fetch_one(&pool)
        .await?;
        assert!(
            added_at.is_some(),
            "partial update spuriously cleared addedToEveryonesRulesAt for {cid}"
        );
    }
    let fanout_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#,
    )
    .bind(ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        fanout_jobs, 0,
        "partial update enqueued duplicate fan-out jobs"
    );
    Ok(())
}

/// `#16557` (`R3-T2-15`): `project-can-send` uses `is_channel_failing` & Node's non-fallback
/// Twilio rule on both Cloud and self-hosted; `project-products` returns live `neededPlans`;
/// and `telemetry-ingestion-budget` reads live Valkey team & label day counters.
#[tokio::test]
async fn r3_t2_15_project_can_send_needed_plans_and_team_label_budgets() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, "Free Cloud", Some("Free")).await?;
    let owner = seed_user(&pool, "Owner", "owner@cloud.test").await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner.to_string(),
        session_id: Some("sess-1".to_string()),
        is_master_admin: false,
        exp: None,
    })?;

    // (a1) Self-hosted GlobalConfig.serverSendingHealth with failingSince/credentialsProblem.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version",
             "smtpFromEmail", "smtpFromName", "smtpHost", "smtpPort",
             "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
             "serverSendingHealth", "createdAt", "updatedAt")
           VALUES ('00000000-0000-0000-0000-000000000000', 1,
             'noreply@sh.test', 'OneUptime', 'smtp.sh.test', 587,
             'AC123', 'tok123', '+15550001111',
             $1, NOW(), NOW())"#,
    )
    .bind(json!({
        "email": { "failingSince": "2026-01-01T00:00:00.000Z" },
        "sms": { "credentialsProblem": "Twilio rejected credentials" }
    }))
    .execute(&pool)
    .await?;

    let self_hosted_app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        Arc::clone(&resolver) as Arc<dyn AuthResolver>,
        Arc::new(PgCoreStore::new(pool.clone())),
    )));
    let (st, sh_send) = send_http(
        &self_hosted_app,
        Method::GET,
        "/api/project-can-send",
        Some(&jwt),
        None,
        Some(project),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sh_send}");
    assert_eq!(
        sh_send,
        json!({ "email": false, "sms": false, "call": true })
    );

    // (a2) Failing project-default Twilio config MUST return false even on Cloud (non-fallback!).
    let cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug", "providerType",
             "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber", "usedFor",
             "isProjectDefault", "sendingHealth", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Default Twilio', 'default-twilio', 'Twilio', 'AC999', 'tok999', '+15559990000',
             'Calls and SMS', true, $3, 1, NOW(), NOW())"#,
    )
    .bind(cfg_id)
    .bind(project)
    .bind(json!({ "sms": { "failingSince": "2026-02-01T00:00:00.000Z" } }))
    .execute(&pool)
    .await?;

    let cloud_app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: true,
            ..CoreDomainConfig::default()
        },
        Arc::clone(&resolver) as Arc<dyn AuthResolver>,
        Arc::new(PgCoreStore::new(pool.clone())),
    )));
    let (st, cloud_send) = send_http(
        &cloud_app,
        Method::GET,
        "/api/project-can-send",
        Some(&jwt),
        None,
        Some(project),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{cloud_send}");
    assert_eq!(
        cloud_send,
        json!({ "email": true, "sms": false, "call": true }),
        "Cloud must not fall back to server SMS when project default Twilio SMS is failing"
    );

    // (b) GET /api/project-products returns non-empty neededPlans on Free Cloud project.
    let (st, free_products) = send_http(
        &cloud_app,
        Method::GET,
        "/api/project-products",
        Some(&jwt),
        None,
        Some(project),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{free_products}");
    let needed = free_products["neededPlans"]
        .as_object()
        .ok_or("neededPlans object")?;
    assert_eq!(
        needed.get("workflows").and_then(Value::as_str),
        Some("Growth"),
        "Free plan should report workflows needs Growth: {needed:?}"
    );
    let (st, sh_products) = send_http(
        &self_hosted_app,
        Method::GET,
        "/api/project-products",
        Some(&jwt),
        None,
        Some(project),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sh_products}");
    assert_eq!(sh_products["neededPlans"], json!({}));

    // (c) Team and label Valkey day counters are read cleanly by telemetry-ingestion-budget.
    if let Ok(valkey_url) = std::env::var("OU_TEST_VALKEY_URL") {
        if !valkey_url.trim().is_empty() {
            let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
            let now = DateTime::<Utc>::from_timestamp_millis(Utc::now().timestamp_millis())
                .ok_or("now")?;
            let reset_time = format!("{:02}:30", (now.hour() + 12) % 24);
            let day = compute_budget_day(now, Some(&reset_time), Some("UTC"));
            sqlx::query(
                r#"UPDATE "GlobalConfig"
                   SET "telemetryIngestionBudgetResetTime" = $1,
                       "telemetryIngestionBudgetResetTimezone" = 'UTC'"#,
            )
            .bind(&reset_time)
            .execute(&pool)
            .await?;

            let team = Uuid::new_v4();
            let label = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'Core', $3, 1, NOW(), NOW())"#,
            )
            .bind(team)
            .bind(project)
            .bind(format!("core-{}", team.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'prod', $3, '#00ff00', 1, NOW(), NOW())"#,
            )
            .bind(label)
            .bind(project)
            .bind(format!("prod-{}", label.simple()))
            .execute(&pool)
            .await?;
            for (team_id, label_id, logs_gb, traces_gb) in [
                (Some(team), None, Some(4), None),
                (None, Some(label), None, Some(2)),
            ] {
                sqlx::query(
                    r#"INSERT INTO "TelemetryIngestionTeamLabelBudget" ("_id", "projectId", "teamId", "labelId",
                         "logsDailyIngestionBudgetInGB", "tracesDailyIngestionBudgetInGB", "version")
                       VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project)
                .bind(team_id)
                .bind(label_id)
                .bind(logs_gb)
                .bind(traces_gb)
                .execute(&pool)
                .await?;
            }

            let gb: i64 = 1024 * 1024 * 1024;
            let team_key = budget_day_key(&day.id, "team", &team.to_string(), "logs");
            let label_key = budget_day_key(&day.id, "label", &label.to_string(), "traces");
            let _: i64 = valkey
                .client()
                .eval(
                    HSET_LUA,
                    vec![team_key.clone()],
                    vec!["used".to_string(), gb.to_string()],
                )
                .await?;
            let _: i64 = valkey
                .client()
                .eval(
                    HSET_LUA,
                    vec![label_key.clone()],
                    vec!["used".to_string(), (gb / 2).to_string()],
                )
                .await?;

            let budget_app = build_router(Arc::new(
                CoreDomainState::with_in_memory_providers(
                    CoreDomainConfig::default(),
                    Arc::clone(&resolver) as Arc<dyn AuthResolver>,
                    Arc::new(PgCoreStore::new(pool.clone())),
                )
                .with_atomic_cache(Arc::clone(&valkey)),
            ));
            let res = send_http(
                &budget_app,
                Method::GET,
                "/api/telemetry-ingestion-budget/project",
                Some(&jwt),
                None,
                Some(project),
                None,
            )
            .await;
            let _: Result<i64, _> = valkey.client().del(team_key.as_str()).await;
            let _: Result<i64, _> = valkey.client().del(label_key.as_str()).await;

            let (st, budget_body) = res?;
            assert_eq!(st, StatusCode::OK, "{budget_body}");
            let owners = budget_body["teamsAndLabels"]
                .as_array()
                .ok_or("teamsAndLabels")?;
            let team_entry = owners
                .iter()
                .find(|o| o["scope"] == "team")
                .ok_or("team entry")?;
            assert_eq!(team_entry["signals"][0]["usedBytes"], gb);
            assert_eq!(team_entry["signals"][0]["percentUsed"], 25);
            assert_eq!(team_entry["signals"][0]["state"], "ok");
            let label_entry = owners
                .iter()
                .find(|o| o["scope"] == "label")
                .ok_or("label entry")?;
            assert_eq!(label_entry["signals"][1]["usedBytes"], gb / 2);
            assert_eq!(label_entry["signals"][1]["percentUsed"], 25);
            assert_eq!(label_entry["signals"][1]["state"], "ok");
        }
    }
    Ok(())
}

/// `#16559` (`R3-T2-17`): `POST /api/global-config/call-and-sms-gateway/test` returns
/// `responseStatusCode: 200` on HTTP 200 and `responseStatusCode: null` on transport error.
#[tokio::test]
async fn r3_t2_17_call_and_sms_gateway_test_returns_response_status_code() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    let master_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: Uuid::new_v4().to_string(),
        session_id: Some("sess-master".to_string()),
        is_master_admin: true,
        exp: None,
    })?;
    let app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        Arc::new(PgCoreStore::new(pool)),
    )));

    // 1. Live local HTTP 200 mock gateway.
    let mock_gw = Router::new().route("/hook", axum_post(|| async { StatusCode::OK }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let gw_addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_gw).await;
    });
    let (st, ok_body) = send_http(
        &app,
        Method::POST,
        "/api/global-config/call-and-sms-gateway/test",
        Some(&master_jwt),
        None,
        None,
        Some(json!({
            "url": format!("http://{gw_addr}/hook"),
            "secret": "gw-secret",
            "to": "+15550001234"
        })),
    )
    .await?;
    server.abort();
    assert_eq!(st, StatusCode::OK, "{ok_body}");
    assert_eq!(ok_body["ok"], true);
    assert_eq!(ok_body["responseStatusCode"], 200);
    assert!(ok_body.get("statusCode").is_none());

    // 2. Unreachable closed local port -> transport error, responseStatusCode MUST be null.
    let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
    let closed_addr = closed_listener.local_addr()?;
    drop(closed_listener);
    let (st, err_body) = send_http(
        &app,
        Method::POST,
        "/api/global-config/call-and-sms-gateway/test",
        Some(&master_jwt),
        None,
        None,
        Some(json!({
            "url": format!("http://{closed_addr}/hook"),
            "secret": "gw-secret",
            "to": "+15550001234"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{err_body}");
    assert_eq!(err_body["ok"], false);
    assert_eq!(err_body.get("responseStatusCode"), Some(&Value::Null));
    assert!(err_body.get("statusCode").is_none());
    Ok(())
}

/// `#16560` (`R3-T2-18`): `CloudConnectionHooks::on_create_success` creates & links a companion
/// telemetry `Service`; `auto_recharge` splits multi-address `financeAccountingEmail` on `,` / `;`;
/// and `POST /api/notification/recharge` allows non-member master admins.
#[tokio::test]
async fn r3_t2_18_cloud_connection_service_and_recharge_parity() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let svc = pg_service(&pool, None)?;
    let project = seed_project(&pool, "Billing Corp", Some("Enterprise")).await?;
    let cloud_tbl = find_table("CloudConnection").ok_or("CloudConnection")?;
    let root = InteractionProps::root();

    // (a) Creating two CloudConnections with the same base name provisions two distinct linked Services.
    let conn1 = svc
        .create(
            cloud_tbl,
            json_map(json!({
                "projectId": project.to_string(),
                "name": "Prod AWS",
                "provider": "aws",
                "config": { "roleArn": "arn:aws:iam::123456789012:role/oneuptime-ro" },
                "secrets": {}
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let conn1_id = Uuid::parse_str(
        conn1
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("conn1 id")?,
    )?;
    let svc1_id: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "serviceId" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(conn1_id)
            .fetch_one(&pool)
            .await?;
    let svc1_id = svc1_id.ok_or("CloudConnection.serviceId was not populated")?;
    let svc1_row = sqlx::query(r#"SELECT "name", "description" FROM "Service" WHERE "_id" = $1"#)
        .bind(svc1_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(svc1_row.try_get::<String, _>("name")?, "Prod AWS");
    assert!(svc1_row
        .try_get::<Option<String>, _>("description")?
        .unwrap_or_default()
        .contains("Prod AWS"));

    // Second connection colliding with existing Service name "Prod AWS" gets numbered "Prod AWS 2".
    let conn2 = svc
        .create(
            cloud_tbl,
            json_map(json!({
                "projectId": project.to_string(),
                "name": "Prod AWS",
                "provider": "aws",
                "config": { "roleArn": "arn:aws:iam::123456789012:role/oneuptime-ro-2" },
                "secrets": {}
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let conn2_id = Uuid::parse_str(
        conn2
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("conn2 id")?,
    )?;
    let svc2_id: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "serviceId" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(conn2_id)
            .fetch_one(&pool)
            .await?;
    let svc2_id = svc2_id.ok_or("second CloudConnection.serviceId was not populated")?;
    assert_ne!(svc1_id, svc2_id);
    let svc2_name: String = sqlx::query_scalar(r#"SELECT "name" FROM "Service" WHERE "_id" = $1"#)
        .bind(svc2_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(svc2_name, "Prod AWS 2");

    // (b) + (c) Multi-recipient financeAccountingEmail splitting + master-admin non-member recharge.
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderCustomerId" = 'cus_corp',
               "sendInvoicesByEmail" = true,
               "financeAccountingEmail" = 'ap@corp.test, billing@corp.test; cfo@corp.test , '
           WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let non_member_master_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: Uuid::new_v4().to_string(),
        session_id: Some("sess-master-admin".to_string()),
        is_master_admin: true,
        exp: None,
    })?;
    let outsider_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: Uuid::new_v4().to_string(),
        session_id: Some("sess-outsider".to_string()),
        is_master_admin: false,
        exp: None,
    })?;

    let billing = Arc::new(RecordingRechargeBilling::default());
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            billing_enabled: true,
            ..CoreDomainConfig::default()
        },
        resolver,
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state.billing_provider = Some(Arc::clone(&billing) as Arc<dyn BillingProvider>);
    let app = build_router(Arc::new(state));

    // Regular non-member is still refused.
    let (st, refused) = send_http(
        &app,
        Method::POST,
        "/api/notification/recharge",
        Some(&outsider_jwt),
        None,
        None,
        Some(json!({ "projectId": project.to_string(), "amount": 50 })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{refused}");

    // Non-member master admin succeeds and splits financeAccountingEmail into 3 recipients.
    let (st, ok_body) = send_http(
        &app,
        Method::POST,
        "/api/notification/recharge",
        Some(&non_member_master_jwt),
        None,
        None,
        Some(json!({ "projectId": project.to_string(), "amount": 50 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ok_body}");
    assert_eq!(
        *billing.recorded_recipients.lock(),
        vec![vec![
            "ap@corp.test".to_string(),
            "billing@corp.test".to_string(),
            "cfo@corp.test".to_string()
        ]]
    );
    assert_eq!(*billing.charged_amounts.lock(), vec![50.0]);
    let balance: i32 = sqlx::query_scalar(
        r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(balance, 5000);
    Ok(())
}
