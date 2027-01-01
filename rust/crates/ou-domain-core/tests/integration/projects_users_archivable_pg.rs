//! Live PostgreSQL integration tests for:
//! - `#14486` Finding 6: User & TeamMember & MemberOnboarding API contracts
//! - `#14486` Finding 7: Narrow SQL `UPDATE`s never clobber concurrent counters/balances
//! - `#14407` #2 item 12: Billing metered `extend_trial` error propagation
//! - `#16132`/`#16133`/`#16137`: Auth/Enterprise/GlobalConfig live PG regressions.

use super::billing_change_plan_pg::{test_plans, FakeStripe};
use super::operator_slack_webhooks_pg::{start_fake_slack, wait_for_posts};
use super::saas_analytics::read_marketing_jobs;
use super::site_tree_pg::until_a_write_is_stopped;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use ou_auth::server_sending::SeatLimitChecker;
use ou_auth::AuthError;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_billing::{
    BillingError, BillingProvider, BillingSubscription, Invoice, InvoiceCharge,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    AccessChangeRelay, CreateBy, DbError, InteractionProps, PermissionRefreshRelay,
    PermissionScope, PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::hooks::{
    register_model_hooks_with_billing, ProjectBillingConfig, TeamMemberHooks,
};
use ou_domain_core::pg_store::{SIGNED_IN_WITHOUT_SSO_REASON, SIGN_IN_SETTINGS_CLEARED_REASON};
use ou_domain_core::saas_analytics::SaasAnalytics;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore, UserStore};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, ModelHookDeps, UserSeatLimitChecker,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::operator_slack::OperatorSlackWebhooks;
use ou_notifications::slack::SlackClient;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "projects-users-archivable-pg-jwt-secret";
const ENCRYPTION_SECRET: &str = "projects-users-archivable-pg-enc-secret";

pub(super) const PROJECT_A: &str = "11111111-1111-4111-8111-111111111111";
const PROJECT_B: &str = "22222222-2222-4222-8222-222222222222";

const MASTER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OWNER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const EDITOR: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const SCOPED_REMOVER: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const TARGET: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
const PENDING_USER: &str = "ffffffff-ffff-4fff-8fff-ffffffffffff";
const NO_READ_USER: &str = "99999999-9999-4999-8999-999999999999";

const TEAM_ALPHA: &str = "77777777-7777-4777-8777-777777777771";
const TEAM_BETA: &str = "77777777-7777-4777-8777-777777777772";
const TEAM_OTHER_PROJ: &str = "77777777-7777-4777-8777-777777777773";

fn parse_id(s: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
    Ok(Uuid::parse_str(s)?)
}

/// Billing stub that succeeds on flat-fee `extend_trial` and fails on the metered
/// subscription so we can verify `#14407` #2 item 12 propagates metered errors.
#[derive(Debug)]
struct FailingMeteredTrialBilling;

#[async_trait]
impl BillingProvider for FailingMeteredTrialBilling {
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

    async fn extend_trial(
        &self,
        subscription_id: &str,
        days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        if subscription_id == "sub_metered_fail" {
            return Err(BillingError::StripeApi {
                status: 502,
                message: "Stripe metered trial extension failed".to_string(),
            });
        }
        Ok(now_unix_secs + i64::from(days) * 86_400)
    }

    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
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

    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Ok(SubscriptionStatus::Trialing)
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
        Ok("seti_test".to_string())
    }

    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        Ok(Vec::new())
    }

    async fn get_invoice(&self, _: &str, _: &str) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
}

pub(super) struct TestHarness {
    pub(super) app: Router,
    master_jwt: String,
    master_session_id: String,
    reauthentication: Arc<dyn ou_domain_core::reauthentication::ReauthenticationStore>,
    pub(super) owner_jwt: String,
    editor_jwt: String,
    scoped_remover_jwt: String,
    monitor_reader_jwt: String,
}

pub(super) async fn seed_and_build(
    pool: &PgPool,
    billing_provider: Option<Arc<dyn BillingProvider>>,
) -> Result<TestHarness, Box<dyn std::error::Error>> {
    seed_and_build_with(pool, billing_provider, |_| {}).await
}

/// `seed_and_build`, with the server's state changed by `customize` before it serves.
async fn seed_and_build_with(
    pool: &PgPool,
    billing_provider: Option<Arc<dyn BillingProvider>>,
    customize: impl FnOnce(&mut CoreDomainState),
) -> Result<TestHarness, Box<dyn std::error::Error>> {
    for (uid, email, name, is_master, password) in [
        (
            MASTER,
            "master@acme.test",
            "Master Admin",
            true,
            Some("hash"),
        ),
        (OWNER, "owner@acme.test", "Olive Owner", false, Some("hash")),
        (
            EDITOR,
            "editor@acme.test",
            "Eddie Editor",
            false,
            Some("hash"),
        ),
        (
            SCOPED_REMOVER,
            "scoped@acme.test",
            "Sam Scoped",
            false,
            Some("hash"),
        ),
        (
            TARGET,
            "target@acme.test",
            "Taylor Target",
            false,
            Some("hash"),
        ),
        (
            PENDING_USER,
            "pending@acme.test",
            "Secret Real Name",
            false,
            None,
        ),
        (
            NO_READ_USER,
            "noread@acme.test",
            "Nora NoRead",
            false,
            Some("hash"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
               "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version")
               VALUES ($1, $2, $3, $4, $5, true, $6, false, false, 1)"#,
        )
        .bind(parse_id(uid)?)
        .bind(email)
        .bind(name)
        .bind(format!("u-{uid}"))
        .bind(password)
        .bind(is_master)
        .execute(pool)
        .await?;
    }

    for (pid, name, slug) in [
        (PROJECT_A, "Alpha Project", "alpha-project"),
        (PROJECT_B, "Beta Project", "beta-project"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdByUserId", "version",
               "incidentCounter", "smsOrCallCurrentBalanceInUSDCents",
               "paymentProviderCustomerId", "paymentProviderSubscriptionId",
               "paymentProviderMeteredSubscriptionId", "paymentProviderSubscriptionStatus")
               VALUES ($1, $2, $3, $4, 1, 42, 5000, 'cus_test', 'sub_flat_ok', 'sub_metered_fail', 'active')"#,
        )
        .bind(parse_id(pid)?)
        .bind(name)
        .bind(slug)
        .bind(parse_id(OWNER)?)
        .execute(pool)
        .await?;
    }

    for (tid, pid, name, slug) in [
        (TEAM_ALPHA, PROJECT_A, "Alpha Team", "alpha-team"),
        (TEAM_BETA, PROJECT_A, "Beta Team", "beta-team"),
        (TEAM_OTHER_PROJ, PROJECT_B, "Gamma Team", "gamma-team"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(parse_id(tid)?)
        .bind(parse_id(pid)?)
        .bind(name)
        .bind(slug)
        .execute(pool)
        .await?;
    }

    // Seed memberships:
    // - OWNER, EDITOR, SCOPED_REMOVER, NO_READ_USER in TEAM_ALPHA
    // - TARGET in TEAM_ALPHA, TEAM_BETA (PROJECT_A) and TEAM_OTHER_PROJ (PROJECT_B)
    // - PENDING_USER invited (unaccepted) to TEAM_ALPHA with inviteeName = 'Invited Friend'
    for (pid, tid, uid) in [
        (PROJECT_A, TEAM_ALPHA, OWNER),
        (PROJECT_A, TEAM_ALPHA, EDITOR),
        (PROJECT_A, TEAM_ALPHA, SCOPED_REMOVER),
        (PROJECT_A, TEAM_ALPHA, NO_READ_USER),
        (PROJECT_A, TEAM_ALPHA, TARGET),
        (PROJECT_A, TEAM_BETA, TARGET),
        (PROJECT_B, TEAM_OTHER_PROJ, TARGET),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, true, 1)"#,
        )
        .bind(parse_id(pid)?)
        .bind(parse_id(tid)?)
        .bind(parse_id(uid)?)
        .execute(pool)
        .await?;
    }

    // Make SCOPED_REMOVER an owner of TEAM_ALPHA (and not TEAM_BETA).
    sqlx::query(
        r#"INSERT INTO "TeamOwnerUser" ("projectId", "ownedTeamId", "userId", "version")
           VALUES ($1, $2, $3, 1)"#,
    )
    .bind(parse_id(PROJECT_A)?)
    .bind(parse_id(TEAM_ALPHA)?)
    .bind(parse_id(SCOPED_REMOVER)?)
    .execute(pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    for pid in [PROJECT_A, PROJECT_B] {
        resolver.add_project(ProjectAuthState {
            project_id: pid.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }

    let master_session_id = Uuid::new_v4().to_string();
    let sign_with_session =
        |uid: &str, is_master: bool, sid: String| -> Result<String, Box<dyn std::error::Error>> {
            resolver.set_user_global_permissions(
                uid,
                UserGlobalAccessPermission {
                    project_ids: vec![PROJECT_A.to_string(), PROJECT_B.to_string()],
                    global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
                },
            );
            Ok(resolver.sign_user_jwt(&UserSessionClaims {
                user_id: uid.to_string(),
                is_master_admin: is_master,
                session_id: Some(sid),
                exp: Some(4_102_444_800),
            })?)
        };
    let sign = |uid: &str, is_master: bool| -> Result<String, Box<dyn std::error::Error>> {
        sign_with_session(uid, is_master, Uuid::new_v4().to_string())
    };

    let master_jwt = sign_with_session(MASTER, true, master_session_id.clone())?;
    let owner_jwt = sign(OWNER, false)?;
    let editor_jwt = sign(EDITOR, false)?;
    let scoped_remover_jwt = sign(SCOPED_REMOVER, false)?;
    let monitor_reader_jwt = sign(NO_READ_USER, false)?;

    resolver.set_user_tenant_permissions(
        OWNER,
        PROJECT_A,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        EDITOR,
        PROJECT_A,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::allow("EditProject"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        SCOPED_REMOVER,
        PROJECT_A,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectTeam"),
                UserPermission::allow("RemoveProjectTeamMembers")
                    .with_scope(PermissionScope::Owned)
                    .with_team(TEAM_ALPHA, Some("Alpha Team")),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        NO_READ_USER,
        PROJECT_A,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectMonitor")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENCRYPTION_SECRET));
    let config = CoreDomainConfig {
        encryption_secret: ENCRYPTION_SECRET.to_string(),
        billing_enabled: billing_provider.is_some(),
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(config, resolver, store);
    if let Some(provider) = billing_provider {
        state.billing_provider = Some(provider);
    }
    customize(&mut state);
    let reauthentication = Arc::clone(&state.reauthentication);
    let state = Arc::new(state);
    let app = build_router(state);

    Ok(TestHarness {
        app,
        master_jwt,
        master_session_id,
        reauthentication,
        owner_jwt,
        editor_jwt,
        scoped_remover_jwt,
        monitor_reader_jwt,
    })
}

pub(super) async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    project_id: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(pid) = project_id {
        builder = builder.header(HEADER_PROJECT_ID, pid);
    }
    let req = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(serde_json::to_vec(&v)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, val))
}

#[tokio::test]
async fn users_teams_onboarding_narrow_updates_and_billing_errors_on_postgres() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, Some(Arc::new(FailingMeteredTrialBilling))).await?;

    // Insert a pending TeamMember + EmailLog failure for PENDING_USER.
    let pending_tm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId",
           "hasAcceptedInvitation", "inviteeName", "inviteeEmail", "version")
           VALUES ($1, $2, $3, $4, false, 'Invited Friend', 'pending@acme.test', 1)"#,
    )
    .bind(pending_tm_id)
    .bind(parse_id(PROJECT_A)?)
    .bind(parse_id(TEAM_ALPHA)?)
    .bind(parse_id(PENDING_USER)?)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "EmailLog" ("projectId", "userId", "toEmail", "subject", "templateType", "status", "statusMessage", "version")
           VALUES ($1, $2, 'pending@acme.test', 'You have been invited to Alpha Project on OneUptime',
                   'InviteMember', 'Error', '550 5.1.1 Mailbox does not exist', 1)"#,
    )
    .bind(parse_id(PROJECT_A)?)
    .bind(parse_id(PENDING_USER)?)
    .execute(&pool)
    .await?;

    // 1. POST /api/user/bulk-update-profiles sets isCompanyPhoneNumberAddedByAdmin = true on phone change.
    let (st, bulk_res) = send_json(
        &h.app,
        Method::POST,
        "/api/user/bulk-update-profiles",
        Some(&h.master_jwt),
        None,
        Some(json!({
            "csvText": "email,name,companyPhoneNumber,timezone,language\ntarget@acme.test,Taylor Updated,+14155550199,America/New_York,fr\nbrandnew@acme.test,Brand New,+14155550188,UTC,en\nbad-email,X,,UTC,en\n",
            "createMissingUsers": true,
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "bulk-update-profiles failed: {bulk_res}"
    );
    assert_eq!(bulk_res["updatedCount"], 1);
    assert_eq!(bulk_res["createdCount"], 1);
    assert_eq!(bulk_res["failed"].as_array().map(Vec::len), Some(1));

    let (phone, added_by_admin, lang): (Option<String>, Option<bool>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "companyPhoneNumber", "isCompanyPhoneNumberAddedByAdmin", "language"
               FROM "User" WHERE "_id" = $1"#,
        )
        .bind(parse_id(TARGET)?)
        .fetch_one(&pool)
        .await?;
    assert_eq!(phone.as_deref(), Some("+14155550199"));
    assert_eq!(added_by_admin, Some(true));
    assert_eq!(lang.as_deref(), Some("fr"));

    // 2. POST /api/user/:userId/projects groups by project, sorts, and paginates.
    let (st, proj_res) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/user/{TARGET}/projects?skip=0&limit=1"),
        Some(&h.master_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "user projects failed: {proj_res}");
    assert_eq!(proj_res["count"], 2);
    assert_eq!(proj_res["limit"], 1);
    assert_eq!(proj_res["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(proj_res["data"][0]["project"]["name"], "Alpha Project");
    assert_eq!(proj_res["data"][0]["teamCount"], 2);

    // 3. POST /api/team-member/search-members respects pending privacy (does not leak User.name).
    let (st, leak_check) = send_json(
        &h.app,
        Method::POST,
        "/api/team-member/search-members",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "text": "Secret Real" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(leak_check["members"], json!([]));

    let (st, invitee_match) = send_json(
        &h.app,
        Method::POST,
        "/api/team-member/search-members",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "text": "Invited Friend" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(invitee_match["members"][0]["userId"], PENDING_USER);
    assert_eq!(invitee_match["members"][0]["name"], "Invited Friend");

    // 4. POST /api/team-member/not-signed-up works for master admin WITHOUT a tenant header.
    let (st, nsu) = send_json(
        &h.app,
        Method::POST,
        "/api/team-member/not-signed-up",
        Some(&h.master_jwt),
        None,
        Some(json!({ "teamMemberIds": [pending_tm_id.to_string()] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "not-signed-up failed: {nsu}");
    assert_eq!(nsu["teamMemberIds"], json!([pending_tm_id.to_string()]));

    // 5. POST /api/team-member/invitation-emails-not-sent & -in-projects read EmailLog errors.
    let (st, not_sent) = send_json(
        &h.app,
        Method::POST,
        "/api/team-member/invitation-emails-not-sent",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "userIds": [PENDING_USER] })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "invitation-emails-not-sent failed: {not_sent}"
    );
    assert_eq!(not_sent["people"][0]["userId"], PENDING_USER);
    assert_eq!(
        not_sent["people"][0]["statusMessage"],
        "550 5.1.1 Mailbox does not exist"
    );

    let (st, not_sent_all) = send_json(
        &h.app,
        Method::POST,
        "/api/team-member/invitation-emails-not-sent-in-projects",
        Some(&h.master_jwt),
        None,
        Some(json!({
            "invitees": [{ "projectId": PROJECT_A, "userId": PENDING_USER }]
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "invitation-emails-not-sent-in-projects failed: {not_sent_all}"
    );
    assert_eq!(not_sent_all["invitees"][0]["projectId"], PROJECT_A);
    assert_eq!(not_sent_all["invitees"][0]["userId"], PENDING_USER);

    // 6. POST /api/team-member/project-removal-reach reports out-of-reach Beta Team for SCOPED_REMOVER.
    let (st, reach) = send_json(
        &h.app,
        Method::POST,
        "/api/team-member/project-removal-reach",
        Some(&h.scoped_remover_jwt),
        Some(PROJECT_A),
        Some(json!({ "userIds": [TARGET] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "project-removal-reach failed: {reach}");
    assert_eq!(reach["people"].as_array().map(Vec::len), Some(1));
    assert_eq!(reach["people"][0]["userId"], TARGET);
    assert_eq!(reach["people"][0]["hasTeamInReach"], true);
    assert_eq!(reach["people"][0]["teamNames"], json!(["Beta Team"]));

    // 7. Member onboarding allows EditProject permission & performs narrow SQL UPDATE without
    //    clobbering concurrent incidentCounter or smsOrCallCurrentBalanceInUSDCents (`#14486` #7).
    sqlx::query(
        r#"UPDATE "Project"
           SET "incidentCounter" = 777, "smsOrCallCurrentBalanceInUSDCents" = 9876
           WHERE "_id" = $1"#,
    )
    .bind(parse_id(PROJECT_A)?)
    .execute(&pool)
    .await?;

    let (st, ob) = send_json(
        &h.app,
        Method::POST,
        "/api/member-onboarding/config",
        Some(&h.editor_jwt),
        Some(PROJECT_A),
        Some(json!({
            "openForNewMembersOnJoin": true,
            "phoneStepMode": "optional",
            "customInstructionsTitle": "Hello SRE!",
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "EditProject must allow onboarding config: {ob}"
    );
    assert_eq!(ob["canEditConfig"], true);
    assert_eq!(ob["config"]["customInstructionsTitle"], "Hello SRE!");

    // Visibility & pins narrow UPDATEs must also preserve concurrent counters & balances.
    let (st, _) = send_json(
        &h.app,
        Method::POST,
        "/api/project-products/visibility",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "hidden": ["logs"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_json(
        &h.app,
        Method::POST,
        "/api/project-products/pins",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "pinned": ["incidents"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (counter, balance): (Option<i32>, Option<i32>) = sqlx::query_as(
        r#"SELECT "incidentCounter", "smsOrCallCurrentBalanceInUSDCents"
           FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(parse_id(PROJECT_A)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        counter,
        Some(777),
        "narrow updates must never clobber incidentCounter"
    );
    assert_eq!(
        balance,
        Some(9876),
        "narrow updates must never clobber smsOrCallCurrentBalanceInUSDCents"
    );

    // 8. `#14407` #2 item 12: failing metered subscription `extend_trial` propagates error!
    let future_iso = (Utc::now() + chrono::Duration::days(14)).to_rfc3339();
    let (st, ext_err) = send_json(
        &h.app,
        Method::PUT,
        &format!("/api/project/{PROJECT_A}/extend-trial"),
        Some(&h.master_jwt),
        None,
        Some(json!({ "data": { "trialEndsAt": future_iso } })),
    )
    .await?;
    assert!(
        st.is_client_error() || st.is_server_error(),
        "metered extend_trial failure must propagate instead of succeeding: {st} {ext_err}"
    );

    Ok(())
}

/// What a project's owner saves while another request about the project is on its way stays as they
/// saved it. Each of these requests wrote the whole project back as it had read it, so a member
/// who reads monitors and nothing more took SSO off the sign-in again by pinning a product in the
/// same moment. They write what they are about: a pinned product and a voided invoice are not the
/// project's at all, and wait for nobody.
#[tokio::test]
async fn what_its_owner_saves_in_the_same_moment_stays_on_the_project() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build_with(&pool, Some(FakeStripe::new(true)), |state| {
        state.subscription_plans = test_plans();
    })
    .await?;
    let id = parse_id(PROJECT_A)?;
    let [member, owner] = [&h.monitor_reader_jwt, &h.owner_jwt].map(|jwt| (jwt, Some(PROJECT_A)));
    let master = (&h.master_jwt, None);
    let of_project = |action: &str| (Method::PUT, format!("/api/project/{PROJECT_A}/{action}"));
    let post = |path: &str| (Method::POST, format!("/api/{path}"));
    let trial_end = (Utc::now() + ChronoDuration::days(14)).to_rfc3339();
    let credit = json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": 1, "reason": "Credit" });
    for ((method, uri), (jwt, project), body, writes_the_project) in [
        (
            post("project-products/pins"),
            member,
            json!({ "pinned": ["incidents"] }),
            false,
        ),
        (
            post("project-products/visibility"),
            owner,
            json!({ "hidden": ["logs"] }),
            true,
        ),
        (
            post("member-onboarding/config"),
            owner,
            json!({ "customInstructionsTitle": "Hello SRE!" }),
            true,
        ),
        (
            of_project("change-plan"),
            owner,
            json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }),
            true,
        ),
        (
            of_project("admin-change-plan"),
            master,
            json!({ "data": { "paymentProviderPlanId": "price_ent_m" } }),
            true,
        ),
        (
            of_project("extend-trial"),
            master,
            json!({ "data": { "trialEndsAt": trial_end } }),
            true,
        ),
        (
            of_project("adjust-balance"),
            master,
            json!({ "data": credit }),
            true,
        ),
        (
            of_project("admin-void-invoice"),
            master,
            json!({ "data": { "paymentProviderInvoiceId": "in_open" } }),
            false,
        ),
    ] {
        let save = |(is_sso_required, name, counter, balance): (bool, &'static str, i32, i32)| {
            sqlx::query(
                r#"UPDATE "Project"
                   SET "requireSsoForLogin" = $2, "manageSignInWithSso" = $2, "name" = $3,
                       "incidentCounter" = $4, "smsOrCallCurrentBalanceInUSDCents" = $5
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(is_sso_required)
            .bind(name)
            .bind(counter)
            .bind(balance)
        };
        save((false, "Alpha Project", 42, 5000))
            .execute(&pool)
            .await?;
        // The request reads the project as it was before the owner's change, and writes after it.
        let mut owners_change = pool.begin().await?;
        save((true, "Alpha", 43, 4900))
            .execute(&mut *owners_change)
            .await?;
        let mut request = Box::pin(send_json(
            &h.app,
            method,
            &uri,
            Some(jwt),
            project,
            Some(body),
        ));
        let early = tokio::select! {
            early = &mut request => Some(early?),
            stopped = until_a_write_is_stopped(&pool) => stopped.map(|()| None)?,
        };
        owners_change.commit().await?;
        let waited = early.is_none();
        let (status, answer) = match early {
            Some(answer) => answer,
            None => request.await?,
        };
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        let kept: (bool, bool, String, i32, i32) = sqlx::query_as(
            r#"SELECT "requireSsoForLogin", "manageSignInWithSso", "name", "incidentCounter",
                      "smsOrCallCurrentBalanceInUSDCents"
               FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        let balance = match uri.ends_with("adjust-balance") {
            true => 5000,
            false => 4900,
        };
        let saved = (true, true, "Alpha".to_string(), 43, balance);
        assert_eq!(kept, saved, "{uri}");
        assert_eq!(waited, writes_the_project, "{uri}");
    }
    Ok(())
}

/// `#14406` Finding 2: generic `GET|POST /<model>/:id/usage` and `POST /<model>/usage`
/// routes across archivable value tables report Refused/Cleared/Deleted/RemovedFromList/Personal
/// consequences accurately and enforce read permissions.
/// The project's products answer, as its owner reads it.
async fn project_products(
    h: &TestHarness,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    send_json(
        &h.app,
        Method::GET,
        "/api/project-products",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await
}

/// A server started with `SERVER_PRODUCTS` whose admin has not saved the Products page yet -
/// `GlobalConfig.serverProducts` is NULL - runs with the products it names on and the rest off,
/// as Node's `ServerProducts` reads it (#14568): the project's products answer says so, and
/// pinning a product the server has off is refused. Once an admin saves, what they saved holds.
#[tokio::test]
async fn the_starting_value_of_server_products_holds_until_an_admin_saves() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version", "serverProducts")
           VALUES ($1, NOW(), NOW(), 1, NULL)
           ON CONFLICT ("_id") DO UPDATE SET "serverProducts" = NULL"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let h = seed_and_build_with(&pool, None, |state| {
        state.server_products_env = "monitors".to_string();
    })
    .await?;

    let (st, answer) = project_products(&h).await?;
    assert_eq!(st, StatusCode::OK, "{answer}");
    let off = answer["offOnServer"]
        .as_object()
        .ok_or("offOnServer is an object")?;
    for product in ["incidents", "status-pages", "on-call", "logs"] {
        assert_eq!(
            off.get(product),
            Some(&json!("switched-off")),
            "{product} is off until an admin saves: {answer}"
        );
    }
    assert!(
        !off.contains_key("monitors"),
        "the product SERVER_PRODUCTS names is on: {answer}"
    );

    // A product the server has off cannot be pinned.
    let (st, refused) = send_json(
        &h.app,
        Method::POST,
        "/api/project-products/pins",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "pinned": ["incidents"] })),
    )
    .await?;
    assert_eq!(
        (st, refused["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("Incidents is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.")
        ),
        "pinning a product that is off: {refused}"
    );
    let (st, pinned) = send_json(
        &h.app,
        Method::POST,
        "/api/project-products/pins",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "pinned": ["monitors"] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{pinned}");

    // What an admin saved holds over the starting value: nothing off.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverProducts" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(json!({ "off": [], "changedAt": "2026-12-19T08:00:00.000Z" }))
        .execute(&pool)
        .await?;
    let (st, answer) = project_products(&h).await?;
    assert_eq!(st, StatusCode::OK, "{answer}");
    assert_eq!(answer["offOnServer"], json!({}), "{answer}");
    Ok(())
}

/// Adds a row to `table` in `PROJECT_A`, with something in every column that must have a value.
/// `with` names further columns, their values written as SQL.
async fn add_record(pool: &PgPool, table: &str, with: &[(&str, &str)]) -> TestResult {
    let needed: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "column_name"::text, "udt_name"::text FROM information_schema.columns
           WHERE "table_schema" = 'public' AND "table_name" = $1
             AND "is_nullable" = 'NO' AND "column_default" IS NULL"#,
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    let mut row: BTreeMap<String, String> = needed
        .into_iter()
        .map(|(column, kind)| {
            let value = match kind.as_str() {
                "uuid" => "gen_random_uuid()",
                "bool" => "false",
                "timestamptz" => "now()",
                "int2" | "int4" | "int8" | "numeric" | "float4" | "float8" => "0",
                "json" | "jsonb" => "'{}'",
                // Its own in each row, as a key has to be.
                _ => "gen_random_uuid()::text",
            };
            (column, value.to_string())
        })
        .collect();
    row.insert("projectId".to_string(), format!("'{PROJECT_A}'"));
    for (column, value) in with {
        row.insert((*column).to_string(), (*value).to_string());
    }
    let columns: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
    let values: Vec<String> = row.into_values().collect();
    let mut tx = pool.begin().await?;
    // What the row points at is no matter here.
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ({}) VALUES ({})"#,
        columns.join(", "),
        values.join(", ")
    )))
    .execute(&mut *tx)
    .await
    .map_err(|error| format!("{table}: {error}"))?;
    tx.commit().await?;
    Ok(())
}

/// The products `bearer` hears are in use, not set up or without anything yet.
async fn usage_for(h: &TestHarness, bearer: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, answer) = send_json(
        &h.app,
        Method::GET,
        "/api/project-products",
        Some(bearer),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(answer["usage"].clone())
}

/// What a project uses is said for every product and in the Dashboard's own words, as Node says
/// it (`fixtures/node_project_usage.json`, which a test in `packages/Common` holds to the rules
/// the Dashboard still reads): with another word Search, Home and the header leave the product
/// out (#17103).
#[tokio::test]
async fn what_a_project_uses_is_said_in_the_dashboards_words() -> TestResult {
    let node: Value = serde_json::from_str(include_str!("../fixtures/node_project_usage.json"))?;
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;
    assert_eq!(usage_for(&h, &h.owner_jwt).await?, node["empty"]);

    // Records a product's first page does not count.
    let uncounted: [(&str, &[(&str, &str)]); 5] = [
        ("Monitor", &[("deletedAt", "now()")]),
        ("InventoryItem", &[("isArchived", "true")]),
        ("CloudResource", &[("cloudResourceKind", "'resource'")]),
        ("DataStore", &[("kind", "'Security Events'")]),
        ("SecurityLogSource", &[("isEnabled", "false")]),
    ];
    for (table, with) in uncounted {
        add_record(&pool, table, with).await?;
    }
    assert_eq!(usage_for(&h, &h.owner_jwt).await?, node["empty"]);

    for milestone in [
        "first_logs_received",
        "first_metrics_received",
        "first_traces_received",
        "first_profiles_received",
        "first_exceptions_received",
        "first_llm_calls_received",
    ] {
        let milestone = format!("'{milestone}'");
        add_record(&pool, "ProjectMilestone", &[("milestone", &milestone)]).await?;
    }
    assert_eq!(usage_for(&h, &h.owner_jwt).await?, node["firstData"]);

    // A bucket is a store of data; it is watched once its paths are named.
    add_record(&pool, "DataStore", &[("kind", "'AWS S3 Bucket'")]).await?;
    let usage = usage_for(&h, &h.owner_jwt).await?;
    assert_eq!(usage["data-security"], "in_use");
    assert_eq!(usage["data-observability"], "not_set_up");
    sqlx::query(r#"UPDATE "DataStore" SET "watchedPaths" = 'orders/' WHERE "kind" = $1"#)
        .bind("AWS S3 Bucket")
        .execute(&pool)
        .await?;
    let usage = usage_for(&h, &h.owner_jwt).await?;
    assert_eq!(usage["data-observability"], "in_use");

    for table in [
        "Monitor",
        "Incident",
        "Alert",
        "OnCallDutyPolicy",
        "StatusPage",
        "ScheduledMaintenance",
        "ServiceLevelObjective",
        "AIInsight",
        "CodeRepository",
        "InventoryItem",
        "Service",
        "DatabaseServer",
        "MessageQueue",
        "RumApplication",
        "Host",
        "KubernetesCluster",
        "DockerHost",
        "DockerSwarmCluster",
        "PodmanHost",
        "ProxmoxCluster",
        "OpenStackCloud",
        "VMwareVCenter",
        "XcpNgPool",
        "CephCluster",
        "StorageArray",
        "NetworkDevice",
        "IoTFleet",
        "CloudConnection",
        "ServerlessFunction",
        "Dashboard",
        "Workflow",
        "Runbook",
        "Form",
    ] {
        add_record(&pool, table, &[]).await?;
    }
    add_record(
        &pool,
        "CloudResource",
        &[("cloudResourceKind", "'environment'")],
    )
    .await?;
    add_record(&pool, "SecurityTelemetrySource", &[("isEnabled", "true")]).await?;
    assert_eq!(usage_for(&h, &h.owner_jwt).await?, node["everything"]);

    // Who may not read a product's records does not learn here that it has any.
    let first_data = [
        "logs",
        "metrics",
        "traces",
        "profiles",
        "exceptions",
        "llm",
        "topology",
    ];
    let heard = |usage: Value| -> Result<BTreeSet<String>, &'static str> {
        Ok(usage
            .as_object()
            .ok_or("no usage")?
            .keys()
            .cloned()
            .collect())
    };
    let mut allowed: BTreeSet<String> = first_data.into_iter().map(str::to_string).collect();
    let usage = usage_for(&h, &h.scoped_remover_jwt).await?;
    assert_eq!(heard(usage)?, allowed);
    allowed.insert("monitors".to_string());
    let usage = usage_for(&h, &h.monitor_reader_jwt).await?;
    assert_eq!(heard(usage)?, allowed);
    Ok(())
}

/// Whoever made a site works with Network, whatever stands there yet (#22009). Once the last
/// site and the last device are gone, there is something to set up again.
#[tokio::test]
async fn a_network_site_with_no_device_says_network_is_in_use() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;
    let network = async || -> Result<Value, Box<dyn std::error::Error>> {
        Ok(usage_for(&h, &h.owner_jwt).await?["network"].clone())
    };
    assert_eq!(network().await?, "not_set_up");
    add_record(&pool, "NetworkSite", &[]).await?;
    assert_eq!(network().await?, "in_use");
    add_record(&pool, "NetworkDevice", &[]).await?;
    for (deleted, then) in [("NetworkSite", "in_use"), ("NetworkDevice", "not_set_up")] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{deleted}" SET "deletedAt" = now()"#
        )))
        .execute(&pool)
        .await?;
        assert_eq!(network().await?, then, "the last {deleted} is gone");
    }
    Ok(())
}

/// Home offers to show a hidden product that got data, but not one the server has switched off,
/// which nobody in the project could show.
#[tokio::test]
async fn home_does_not_offer_a_hidden_product_that_the_server_has_off() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;
    sqlx::query(r#"UPDATE "Project" SET "productSettings" = $2 WHERE "_id" = $1"#)
        .bind(parse_id(PROJECT_A)?)
        .bind(json!({ "hidden": ["monitors", "hosts", "forms"], "chosenBy": "member" }))
        .execute(&pool)
        .await?;
    for table in ["Monitor", "Host"] {
        add_record(&pool, table, &[]).await?;
    }
    let (_, answer) = project_products(&h).await?;
    assert_eq!(answer["hiddenWithData"], json!(["monitors", "hosts"]));
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "serverProducts") VALUES ($1, 1, $2)
           ON CONFLICT ("_id") DO UPDATE SET "serverProducts" = EXCLUDED."serverProducts""#,
    )
    .bind(Uuid::nil())
    .bind(json!({ "off": ["hosts"], "changedAt": "2026-12-19T08:00:00.000Z" }))
    .execute(&pool)
    .await?;
    let (_, answer) = project_products(&h).await?;
    assert_eq!(answer["hiddenWithData"], json!(["monitors"]), "{answer}");
    Ok(())
}

#[tokio::test]
async fn wave4g_shared_names_unique_names_used_by_and_oss_check_in() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;

    // 1. Seed two monitors with matching normalized names ("API Gateway" and "  api   gateway ")
    let ms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority)
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(ms_id)
    .bind(Uuid::parse_str(PROJECT_A)?)
    .execute(&pool)
    .await?;
    let m1 = Uuid::new_v4();
    let m2 = Uuid::new_v4();
    for (mid, name, slug) in [
        (m1, "API Gateway", "api-gateway-1"),
        (m2, "  api   gateway ", "api-gateway-2"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'API', $5)"#,
        )
        .bind(mid)
        .bind(Uuid::parse_str(PROJECT_A)?)
        .bind(name)
        .bind(slug)
        .bind(ms_id)
        .execute(&pool)
        .await?;
    }

    // GET /api/shared-names/Monitor returns the twin group + createdAt map
    let (st, shared) = send_json(
        &h.app,
        Method::GET,
        "/api/shared-names/Monitor",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "shared-names failed: {shared}");
    assert_eq!(shared["groups"].as_array().map(Vec::len), Some(1));
    assert_eq!(shared["groups"][0].as_array().map(Vec::len), Some(2));
    assert!(shared["createdAt"].is_object());

    // GET /api/unique-names/check reports takenBy for "API Gateway"
    let (st, check) = send_json(
        &h.app,
        Method::GET,
        "/api/unique-names/check?tableName=Monitor&name=API%20Gateway",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "unique-names/check failed: {check}");
    assert_eq!(check["isRequired"], false);
    assert!(check["takenBy"]["id"].is_string());

    // The names that are always one of their kind in a project, each for its own reason (#16936).
    for table in ["Team", "OnCallDutyPolicySchedule", "StatusPage", "Label"] {
        let (st, check) = send_json(
            &h.app,
            Method::GET,
            &format!("/api/unique-names/check?tableName={table}&name=Nobody%20has%20it"),
            Some(&h.owner_jwt),
            Some(PROJECT_A),
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{table}: {check}");
        assert_eq!(check["isRequired"], true, "{table}");
        assert_eq!(check["takenBy"], Value::Null, "{table}");
    }

    // GET /api/unique-names/duplicates reports Monitor duplicates
    let (st, dups) = send_json(
        &h.app,
        Method::GET,
        "/api/unique-names/duplicates",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "unique-names/duplicates failed: {dups}");
    assert!(dups["kinds"].as_array().is_some_and(|ks| ks
        .iter()
        .any(|k| k["tableName"] == "Monitor" && k["groupCount"] == 1)));

    // 2. GET /api/project-server-impact returns real degraded timestamps when open
    //    InstanceHealthFindingPeriod rows exist on self-hosted, and suppresses on Cloud.
    let (st, impact) = send_json(
        &h.app,
        Method::GET,
        "/api/project-server-impact",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "project-server-impact failed: {impact}");
    assert!(impact["telemetryDelayed"].is_null());
    assert!(impact["notificationsDelayed"].is_null());
    assert!(impact["monitorsCheckedLate"].is_null());

    let now = DateTime::from_timestamp_millis(Utc::now().timestamp_millis())
        .ok_or("invalid timestamp")?;
    let t_tel = now - ChronoDuration::minutes(9);
    let t_notif = now - ChronoDuration::minutes(6);
    let t_mon = now - ChronoDuration::minutes(4);
    let t_seen = now - ChronoDuration::minutes(1);
    for (finding_key, finding_id, opened_at) in [
        (
            "clickhouse-inserts-refused-otel",
            "clickhouse-inserts-refused",
            t_tel,
        ),
        (
            "queue-backlog-WorkerNotifications",
            "queue-backlog",
            t_notif,
        ),
        ("global-probe-behind-us-east", "global-probe-behind", t_mon),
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
        .bind(t_seen)
        .bind(&finding)
        .execute(&pool)
        .await?;
    }
    let impact_auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    impact_auth.add_project(ProjectAuthState {
        project_id: PROJECT_A.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    impact_auth.set_user_global_permissions(
        OWNER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJECT_A.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    impact_auth.set_user_tenant_permissions(
        OWNER,
        PROJECT_A,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let impact_jwt = impact_auth.sign_user_jwt(&UserSessionClaims {
        user_id: OWNER.to_string(),
        is_master_admin: false,
        session_id: Some(Uuid::new_v4().to_string()),
        exp: Some(4_102_444_800),
    })?;
    let impact_store =
        Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENCRYPTION_SECRET));
    let self_hosted_app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        impact_auth.clone(),
        impact_store.clone(),
    )));
    let (st, degraded) = send_json(
        &self_hosted_app,
        Method::GET,
        "/api/project-server-impact",
        Some(&impact_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "degraded server-impact: {degraded}");
    let fmt_iso = |dt: DateTime<Utc>| dt.to_rfc3339_opts(SecondsFormat::Millis, true);
    assert_eq!(degraded["telemetryDelayed"]["since"], fmt_iso(t_tel));
    assert_eq!(degraded["notificationsDelayed"]["since"], fmt_iso(t_notif));
    assert_eq!(degraded["monitorsCheckedLate"]["since"], fmt_iso(t_mon));

    // OneUptime Cloud (billing_enabled == true) suppresses all three impact areas.
    let cloud_app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            billing_enabled: true,
            ..CoreDomainConfig::default()
        },
        impact_auth.clone(),
        impact_store.clone(),
    )));
    let (st, cloud_impact) = send_json(
        &cloud_app,
        Method::GET,
        "/api/project-server-impact",
        Some(&impact_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "cloud server-impact: {cloud_impact}");
    assert!(cloud_impact["telemetryDelayed"].is_null());
    assert!(cloud_impact["notificationsDelayed"].is_null());
    assert!(cloud_impact["monitorsCheckedLate"].is_null());

    // Closing the finding periods restores all three areas to null on a fresh read.
    sqlx::query(r#"UPDATE "InstanceHealthFindingPeriod" SET "closedAt" = NOW()"#)
        .execute(&pool)
        .await?;
    let recovered_app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        impact_auth,
        impact_store,
    )));
    let (st, recovered) = send_json(
        &recovered_app,
        Method::GET,
        "/api/project-server-impact",
        Some(&impact_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "recovered server-impact: {recovered}");
    assert!(recovered["telemetryDelayed"].is_null());
    assert!(recovered["notificationsDelayed"].is_null());
    assert!(recovered["monitorsCheckedLate"].is_null());

    // 3. POST /api/open-source-deployment/register & /check-in
    let (st, _) = send_json(
        &h.app,
        Method::POST,
        "/api/open-source-deployment/register",
        None,
        None,
        Some(json!({
            "instanceUrl": "https://status.acme-prod.io/",
            "oneuptimeVersion": "18.7.0",
            "email": "ops@acme-prod.io",
            "name": "Acme Ops",
            "companyName": "Acme Corp",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &h.app,
        Method::POST,
        "/api/open-source-deployment/check-in",
        None,
        None,
        Some(json!({
            "instanceUrl": "https://status.acme-prod.io",
            "oneuptimeVersion": "18.8.0",
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let stored_ver: String = sqlx::query_scalar(
        r#"SELECT "oneuptimeVersion" FROM "OpenSourceDeployment" WHERE "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_ver, "18.8.0");

    // 4. GET /api/used-by/monitor/:id & POST /api/used-by/monitor
    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Main Status', 'main-status')"#,
    )
    .bind(sp_id)
    .bind(Uuid::parse_str(PROJECT_A)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (_id, version, "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'API', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::parse_str(PROJECT_A)?)
    .bind(sp_id)
    .bind(m1)
    .execute(&pool)
    .await?;

    let (st, used) = send_json(
        &h.app,
        Method::GET,
        &format!("/api/used-by/monitor/{m1}"),
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "used-by summary failed: {used}");
    assert!(used["groups"].as_array().is_some_and(|gs| gs
        .iter()
        .any(|g| g["relation"] == "MonitorStatusPages" && g["count"] == 1)));

    let (st, bulk) = send_json(
        &h.app,
        Method::POST,
        "/api/used-by/monitor",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "recordIds": [m1.to_string(), m2.to_string()] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "used-by bulk failed: {bulk}");
    assert_eq!(bulk["recordCount"], 2);

    Ok(())
}

#[derive(Debug, Default)]
struct StubInviteEmailStore {
    logs: Mutex<Vec<EmailLogRow>>,
}

#[async_trait]
impl NotificationRecords for StubInviteEmailStore {
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }

    async fn record_send_result(
        &self,
        _timeline_id: &str,
        _succeeded: bool,
        _status_message: &str,
    ) -> Result<bool, DbError> {
        Ok(true)
    }
}

#[async_trait]
impl EmailStore for StubInviteEmailStore {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(Some(ServerEmailSettings {
            smtp_host: Some("smtp.acme.test".to_string()),
            smtp_port: Some(587),
            smtp_from_email: Some("noreply@acme.test".to_string()),
            smtp_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }))
    }

    async fn create_email_log(&self, row: &EmailLogRow) -> Result<(), DbError> {
        self.logs.lock().push(row.clone());
        Ok(())
    }

    async fn create_server_email_log(&self, _row: PgRow) -> Result<(), DbError> {
        Ok(())
    }
}

#[derive(Debug)]
struct CapturingInviteTransport {
    sent: Arc<Mutex<Vec<(String, String, String)>>>,
}

#[async_trait]
impl MailTransport for CapturingInviteTransport {
    fn provider_name(&self) -> &'static str {
        "CapturingInviteSMTP"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push((
            message.to.clone(),
            message.subject.clone(),
            message.html.clone(),
        ));
        Ok(Some("captured-invite-msg-id".to_string()))
    }
}

#[derive(Debug, Default)]
struct CapturingInviteTransports {
    sent: Arc<Mutex<Vec<(String, String, String)>>>,
}

#[async_trait]
impl MailTransports for CapturingInviteTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(CapturingInviteTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(CapturingInviteTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

/// On a server that cannot send email an invitation is made all the same. Its email is in the
/// project's Email Log as one that failed, which Settings > Users says of whoever is invited, and
/// Resend Invitation says why it sends none.
#[tokio::test]
async fn an_invitation_on_a_server_without_email_is_listed_as_not_sent() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;
    let mut hooks = PgHookRegistry::new();
    hooks.register("TeamMember", Arc::new(TeamMemberHooks::default()))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let membership = json!({ "projectId": PROJECT_A, "teamId": TEAM_ALPHA });
    let membership = membership.as_object().cloned().unwrap_or_default();
    let mut create = CreateBy::new(membership, InteractionProps::root());
    create
        .misc_data_props
        .insert("email".to_string(), json!("pending@acme.test"));
    let table = find_table("TeamMember").ok_or("TeamMember table")?;
    let invited = service.create_with(table, create).await?.record;
    assert_eq!(invited["userId"], json!(PENDING_USER));

    // The email is tried once the invitation is made.
    let mut logged: Option<(Option<String>, Option<String>)> = None;
    for _ in 0..200 {
        logged = sqlx::query_as(
            r#"SELECT "templateType", "status" FROM "EmailLog"
               WHERE "projectId" = $1 AND "userId" = $2"#,
        )
        .bind(parse_id(PROJECT_A)?)
        .bind(parse_id(PENDING_USER)?)
        .fetch_optional(&pool)
        .await?;
        if logged.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let failed = ["InviteMember.hbs", "Error"].map(|text| Some(text.to_string()));
    assert_eq!(
        logged.map(|(template, status)| [template, status]),
        Some(failed)
    );
    let (st, not_sent) = send_json(
        &h.app,
        Method::POST,
        "/api/team-member/invitation-emails-not-sent",
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        Some(json!({ "userIds": [PENDING_USER] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "not-sent failed: {not_sent}");
    let people = not_sent["people"].as_array().map(Vec::len);
    assert_eq!(people, Some(1), "{not_sent}");

    let invitation = invited["_id"].as_str().ok_or("no invitation")?;
    let (st, answer) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/team-member/{invitation}/resend-invitation"),
        Some(&h.owner_jwt),
        Some(PROJECT_A),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{answer}");
    let no_email = "This server cannot send email yet, so their invitation cannot be sent again. Ask your server's admin to set up email.";
    assert_eq!(answer["message"], json!(no_email));
    Ok(())
}

/// How much of a sign-in link and of another address that waits for its link an account holds.
async fn links_and_waiting_address_of(
    pool: &PgPool,
    user: &str,
) -> Result<i32, Box<dyn std::error::Error>> {
    let held = sqlx::query_scalar(
        r#"SELECT num_nonnulls("magicLinkToken", "magicLinkExpires", "newUnverifiedTemporaryEmail",
                               "newUnverifiedTemporaryEmailExpires")
           FROM "User" WHERE "_id" = $1"#,
    );
    Ok(held.bind(parse_id(user)?).fetch_one(pool).await?)
}

/// The master admin's session confirmed it's them, just now.
async fn confirm_master(h: &TestHarness) -> TestResult {
    h.reauthentication
        .set(
            &format!("reauthentication:confirmed:{}", h.master_session_id),
            json!({ "userId": MASTER, "confirmedAt": Utc::now().timestamp_millis() }).to_string(),
            Duration::from_secs(600),
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn admin_set_password_and_sign_in_clearing_clear_magic_link_token_on_postgres() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;
    confirm_master(&h).await?;

    // 1. Seed a live magic link token on TARGET, then run POST /api/user/:id/set-password.
    sqlx::query(
        r#"UPDATE "User"
           SET "magicLinkToken" = 'hashed-magic-1',
               "magicLinkExpires" = now() + interval '15 minutes',
               "newUnverifiedTemporaryEmail" = 'waiting@acme.test',
               "newUnverifiedTemporaryEmailExpires" = now() + interval '1 day'
           WHERE "_id" = $1"#,
    )
    .bind(parse_id(TARGET)?)
    .execute(&pool)
    .await?;

    let (st, body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/user/{TARGET}/set-password"),
        Some(&h.master_jwt),
        None,
        Some(json!({ "password": "Brand-New-Strong-Admin-Pass-99!" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "admin set-password failed: {body}");

    assert_eq!(links_and_waiting_address_of(&pool, TARGET).await?, 0);

    // 2. Re-seed a live magic link token on TARGET, then run POST /api/user/:id/clear-local-sign-in.
    sqlx::query(
        r#"UPDATE "User"
           SET "magicLinkToken" = 'hashed-magic-2',
               "magicLinkExpires" = now() + interval '15 minutes',
               "newUnverifiedTemporaryEmail" = 'waiting@acme.test',
               "newUnverifiedTemporaryEmailExpires" = now() + interval '1 day'
           WHERE "_id" = $1"#,
    )
    .bind(parse_id(TARGET)?)
    .execute(&pool)
    .await?;

    let (st, body) = send_json(
        &h.app,
        Method::POST,
        &format!("/api/user/{TARGET}/clear-local-sign-in"),
        Some(&h.master_jwt),
        None,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "clear-local-sign-in failed: {body}");

    assert_eq!(links_and_waiting_address_of(&pool, TARGET).await?, 0);

    Ok(())
}

#[derive(Debug)]
struct FullEnterpriseSeatLimit(&'static str);

#[async_trait]
impl SeatLimitChecker for FullEnterpriseSeatLimit {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError> {
        Err(AuthError::BadData(self.0.to_string()))
    }
}

#[async_trait]
impl UserSeatLimitChecker for FullEnterpriseSeatLimit {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        Err(DbError::BadData(self.0.to_string()))
    }
}

/// `#16133`: Enterprise seat limit blocks TeamMember invites for new emails (via
/// `AccountWriteHooks::on_before_create`) and `bulk-update-profiles` (`createMissingUsers: true`),
/// while `bulk-update-profiles` emails updated non-self accounts and skips self.
#[tokio::test]
async fn seat_limit_enforced_on_team_member_invite_and_bulk_update_profiles_emails_non_self(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    const SEAT_MSG: &str = "Your Enterprise license has reached its user seat limit.";
    let mail_store = Arc::new(StubInviteEmailStore::default());
    let transports = Arc::new(CapturingInviteTransports::default());
    let mail = Arc::new(MailService::new(
        mail_store,
        transports.clone(),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));

    let h = seed_and_build_with(&pool, None, |state| {
        state.seat_limit_checker = Arc::new(FullEnterpriseSeatLimit(SEAT_MSG));
        state.mail = Some(Arc::clone(&mail));
    })
    .await?;

    // 1. TeamMember invite for a NEW email goes through `PgService::create_with("User")` ->
    //    `AccountWriteHooks::on_before_create` refuses with SEAT_MSG and inserts neither User nor TeamMember.
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_seat_limit_checker(Arc::new(FullEnterpriseSeatLimit(SEAT_MSG)));
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(&mut hooks, &deps)?;
    hooks.register(
        "TeamMember",
        Arc::new(TeamMemberHooks::default().with_mail_service(Arc::clone(&mail))),
    )?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let tm_table = find_table("TeamMember").ok_or("TeamMember table")?;
    let mut tm_data = Map::new();
    tm_data.insert("projectId".to_string(), json!(PROJECT_A));
    tm_data.insert("teamId".to_string(), json!(TEAM_BETA));
    tm_data.insert("hasAcceptedInvitation".to_string(), json!(false));
    let mut create_by = CreateBy::new(tm_data, InteractionProps::root());
    create_by
        .misc_data_props
        .insert("email".to_string(), json!("capped-new@acme.test"));
    let invite_err = svc
        .create_with(tm_table, create_by)
        .await
        .err()
        .ok_or("inviting a new email must fail when Enterprise seat limit is reached")?;
    assert_eq!(invite_err.to_string(), SEAT_MSG);
    let created_user_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "User" WHERE lower("email") = 'capped-new@acme.test'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_user_count, 0);

    // 2. `POST /api/user/bulk-update-profiles` with `createMissingUsers: true`:
    //    - missing user row fails into `failed` with SEAT_MSG (createdCount == 0),
    //    - non-self existing user (`target@acme.test`) updates AND receives admin profile email,
    //    - self (`master@acme.test`) updates AND receives NO email.
    let (st, bulk_res) = send_json(
        &h.app,
        Method::POST,
        "/api/user/bulk-update-profiles",
        Some(&h.master_jwt),
        None,
        Some(json!({
            "csvText": "email,name,companyPhoneNumber,timezone,language\ntarget@acme.test,Taylor Bulk,+14155550177,America/New_York,fr\nmaster@acme.test,Master Self,,,\nbrandnew-capped@acme.test,Capped User,,UTC,en\n",
            "createMissingUsers": true,
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "bulk-update-profiles failed: {bulk_res}"
    );
    assert_eq!(bulk_res["updatedCount"], 2);
    assert_eq!(bulk_res["createdCount"], 0);
    let failed_rows = bulk_res["failed"].as_array().ok_or("failed array")?;
    assert_eq!(failed_rows.len(), 1, "{bulk_res}");
    assert_eq!(failed_rows[0]["email"], "brandnew-capped@acme.test");
    assert_eq!(failed_rows[0]["error"], SEAT_MSG);

    let missing_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "User" WHERE lower("email") = 'brandnew-capped@acme.test'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(missing_count, 0);

    let sent = transports.sent.lock();
    assert_eq!(
        sent.len(),
        1,
        "only non-self user should be emailed: {sent:?}"
    );
    assert_eq!(sent[0].0, "target@acme.test");
    assert_eq!(sent[0].1, "Your profile was updated by an administrator");
    assert!(sent[0].2.contains("Master Admin (master@acme.test)"));
    assert!(sent[0].2.contains("Name, Phone Number, Timezone, Language"));
    assert!(sent[0].2.contains("marked as added by an administrator"));
    Ok(())
}

/// Somebody an import adds is told of as every other new account is: the people who run the server
/// read of them in their Slack channel, and they count as a sign-up without a password. Whoever
/// had an account already is neither.
#[tokio::test]
async fn whoever_an_import_adds_is_told_of_as_a_new_account() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (slack, posts) = start_fake_slack()
        .await
        .map_err(|error| error.to_string())?;
    let env = EnvSource::from_pairs([
        (
            "MARKETING_WEBHOOK_URL",
            "https://marketing.example.com/events",
        ),
        ("MARKETING_WEBHOOK_SECRET", "a secret of this test"),
    ]);
    let billing = ProjectBillingConfig {
        pool: Some(pool.clone()),
        saas_analytics: Arc::new(SaasAnalytics::from_env(&env, false)),
        operator_slack: OperatorSlackWebhooks {
            on_created_user: Some(format!("{slack}/services/user")),
            slack_client: Some(SlackClient::new(&slack, false)),
            ..OperatorSlackWebhooks::default()
        },
        ..ProjectBillingConfig::default()
    };
    let mut config = PgServiceConfig::default();
    let (permissions, access) = (PermissionRefreshRelay::new(), AccessChangeRelay::new());
    register_model_hooks_with_billing(&mut config.hooks, permissions, access, billing)?;
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let records = Arc::new(PgService::new(executor, config));
    let h = seed_and_build_with(&pool, None, |state| state.records = Some(records)).await?;

    let people = "email,name\ntarget@acme.test,Taylor Bulk\nnewcomer@acme.test,Nia Newcomer\n";
    let (status, answered) = send_json(
        &h.app,
        Method::POST,
        "/api/user/bulk-update-profiles",
        Some(&h.master_jwt),
        None,
        Some(json!({ "csvText": people, "createMissingUsers": true })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answered}");
    assert_eq!(answered["updatedCount"], 1, "{answered}");
    assert_eq!(answered["createdCount"], 1, "{answered}");
    let newcomer: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "email" = 'newcomer@acme.test'"#)
            .fetch_one(&pool)
            .await?;

    let posts = wait_for_posts(&posts, 1).await;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].path, "/services/user");
    let said = posts[0].body.to_string();
    assert!(said.contains("newcomer@acme.test"), "{said}");
    assert!(said.contains("Nia Newcomer"), "{said}");

    let mut sign_ups = read_marketing_jobs(&pool).await?;
    for _ in 0..80 {
        if !sign_ups.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        sign_ups = read_marketing_jobs(&pool).await?;
    }
    assert_eq!(sign_ups.len(), 1, "{sign_ups:?}");
    let (id, event, _) = &sign_ups[0];
    assert_eq!(*id, format!("sign_up:{newcomer}"));
    let expected = json!({ "userId": newcomer, "hasPassword": false });
    assert_eq!(event["data"]["data"], expected);
    Ok(())
}

/// A row of an import with a text longer than an account takes, or with a phone number that is
/// none, fails alone and says what to change; the others are imported.
#[tokio::test]
async fn an_import_says_which_people_have_a_name_too_long() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;
    let (fits, too_long) = ("é".repeat(50), "é".repeat(51));
    let rows = [
        "email,name,phone".to_string(),
        format!("target@acme.test,{too_long},"),
        format!("newcomer@acme.test,{too_long},"),
        format!("other@acme.test,{fits},+1 (415) 555-0142"),
        "owner@acme.test,Olive,call me".to_string(),
    ];
    let (status, answered) = send_json(
        &h.app,
        Method::POST,
        "/api/user/bulk-update-profiles",
        Some(&h.master_jwt),
        None,
        Some(json!({ "csvText": rows.join("\n"), "createMissingUsers": true })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answered}");
    let refusal = "name length cannot be more than 50 characters";
    let failed = |row: i64, email: &str, error: &str| json!({ "rowNumber": row, "email": email, "error": error });
    assert_eq!(
        answered["failed"],
        json!([
            failed(2, "target@acme.test", refusal),
            failed(3, "newcomer@acme.test", refusal),
            failed(
                5,
                "owner@acme.test",
                "Phone is not in valid format: call me"
            ),
        ])
    );
    assert_eq!(
        (&answered["createdCount"], &answered["updatedCount"]),
        (&json!(1), &json!(0))
    );
    let people: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "email", "name", "companyPhoneNumber" FROM "User"
           WHERE "email" IN ('newcomer@acme.test', 'other@acme.test', 'owner@acme.test')
           ORDER BY "email""#,
    )
    .fetch_all(&pool)
    .await?;
    let person = |email: &str, name: &str, phone: Option<&str>| {
        (
            email.to_string(),
            Some(name.to_string()),
            phone.map(str::to_string),
        )
    };
    assert_eq!(
        people,
        [
            person("other@acme.test", &fits, Some("+14155550142")),
            person("owner@acme.test", "Olive Owner", None),
        ]
    );
    Ok(())
}

/// `#16137`: `global_config_*` SSO endpoints run targeted SQL without loading
/// `"File"."file"` BYTEA blobs or overwriting `"User"` rows, and unrelated
/// `PgCoreStore::upsert_user` calls never implicitly revoke concurrent non-SSO sessions.
#[tokio::test]
async fn global_config_sso_sql_paths_never_scan_files_or_clobber_users_and_upsert_preserves_sessions(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let h = seed_and_build(&pool, None).await?;
    let store = PgCoreStore::new(pool.clone()).with_encryption_secret(ENCRYPTION_SECRET);

    // Enable server-wide SSO requirement in GlobalConfig so /end and /clear are permitted.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;

    // Clear seeded passwords on EDITOR, SCOPED_REMOVER, TARGET, PENDING_USER, NO_READ_USER
    // so we control exact saved-setting kinds across every user.
    sqlx::query(
        r#"UPDATE "User" SET "password" = NULL, "enableTwoFactorAuth" = false,
           "resetPasswordToken" = NULL, "resetPasswordExpires" = NULL
           WHERE "_id" <> $1 AND "_id" <> $2"#,
    )
    .bind(parse_id(MASTER)?)
    .bind(parse_id(OWNER)?)
    .execute(&pool)
    .await?;

    // Attach a profile picture File row to OWNER so any full-table User+File scan would touch "File".
    // Execute both the INSERT/UPDATE (which triggers an internal FK index lookup on "File") and
    // pg_stat_force_next_flush() on the SAME connection, and disable autovacuum on "File", so the
    // seed's FK scan is flushed and cleared before we snapshot file_scans_before.
    let pic_id = Uuid::new_v4();
    {
        let mut seed_conn = pool.acquire().await?;
        sqlx::query(r#"ALTER TABLE "File" SET (autovacuum_enabled = false)"#)
            .execute(&mut *seed_conn)
            .await?;
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "file", "name", "fileType", "slug", "isPublic", "createdByUserId", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'avatar.png', 'image/png', 'avatar-png', false, $3, 1, now(), now())"#,
        )
        .bind(pic_id)
        .bind(vec![0x89u8, b'P', b'N', b'G', 1, 2, 3, 4])
        .bind(parse_id(OWNER)?)
        .execute(&mut *seed_conn)
        .await?;
        sqlx::query(r#"UPDATE "User" SET "profilePictureId" = $1 WHERE "_id" = $2"#)
            .bind(pic_id)
            .bind(parse_id(OWNER)?)
            .execute(&mut *seed_conn)
            .await?;
        sqlx::query("SELECT pg_stat_force_next_flush()")
            .execute(&mut *seed_conn)
            .await?;
    }

    // Seed diverse saved sign-in settings across non-master users:
    // - OWNER: has password (already seeded)
    // - EDITOR: active (future) resetPasswordToken only
    // - SCOPED_REMOVER: expired resetPasswordToken only (must NOT count!)
    // - TARGET: unused backup code only
    // - PENDING_USER: used backup code only (must NOT count!)
    // - NO_READ_USER: soft-deleted with password (must NOT count!)
    sqlx::query(
        r#"UPDATE "User" SET "resetPasswordToken" = 'future-tok', "resetPasswordExpires" = now() + interval '1 hour' WHERE "_id" = $1"#,
    )
    .bind(parse_id(EDITOR)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "User" SET "resetPasswordToken" = 'expired-tok', "resetPasswordExpires" = now() - interval '1 hour' WHERE "_id" = $1"#,
    )
    .bind(parse_id(SCOPED_REMOVER)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserTwoFactorBackupCode" ("_id", "userId", "codeHash", "usedAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'unused-hash', NULL, 1, now(), now()),
                  ($3, $4, 'used-hash', now(), 1, now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(parse_id(TARGET)?)
    .bind(Uuid::new_v4())
    .bind(parse_id(PENDING_USER)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "User" SET "password" = 'gone-pw', "deletedAt" = now() WHERE "_id" = $1"#,
    )
    .bind(parse_id(NO_READ_USER)?)
    .execute(&pool)
    .await?;

    // Seed live UserSessions:
    // - MASTER: 1 non-SSO session (must be excluded & left alive!)
    // - OWNER: 2 non-SSO sessions + 1 SSO session (only non-SSO revoked; counts as 1 person)
    // - EDITOR: 1 non-SSO session (revoked; counts as 1 person)
    let master_sess = Uuid::new_v4();
    let owner_pw_1 = Uuid::new_v4();
    let owner_pw_2 = Uuid::new_v4();
    let owner_sso = Uuid::new_v4();
    let editor_pw = Uuid::new_v4();
    for (sid, uid, is_global) in [
        (master_sess, MASTER, true),
        (owner_pw_1, OWNER, true),
        (owner_pw_2, OWNER, true),
        (owner_sso, OWNER, false),
        (editor_pw, EDITOR, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "userId", "refreshToken", "refreshTokenExpiresAt",
               "isRevoked", "additionalInfo", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, now() + interval '7 days', false,
                       jsonb_build_object('isGlobalLogin', $4), 1, now(), now())"#,
        )
        .bind(sid)
        .bind(parse_id(uid)?)
        .bind(Uuid::new_v4().simple().to_string())
        .bind(is_global)
        .execute(&pool)
        .await?;
    }

    // Snapshot OWNER's User version & updatedAt AND File scan count before calling global-config routes.
    let (owner_ver_before, owner_upd_before): (i32, chrono::DateTime<Utc>) =
        sqlx::query_as(r#"SELECT "version", "updatedAt" FROM "User" WHERE "_id" = $1"#)
            .bind(parse_id(OWNER)?)
            .fetch_one(&pool)
            .await?;

    // Reset and clear pg_stat snapshot on "File" (and its indexes) before calling the 3 SQL-backed endpoints.
    let mut stat_conn = pool.acquire().await?;
    sqlx::query(
        r#"SELECT pg_stat_reset_single_table_counters(oid)
           FROM (
               SELECT '"File"'::regclass AS oid
               UNION ALL
               SELECT indexrelid FROM pg_index WHERE indrelid = '"File"'::regclass
           ) t"#,
    )
    .execute(&mut *stat_conn)
    .await?;
    sqlx::query("SELECT pg_stat_clear_snapshot()")
        .execute(&mut *stat_conn)
        .await?;
    let file_scans_before: i64 = sqlx::query_scalar(
        r#"SELECT (COALESCE(pg_stat_get_numscans('"File"'::regclass), 0)
                  + COALESCE((SELECT SUM(pg_stat_get_numscans(indexrelid)) FROM pg_index WHERE indrelid = '"File"'::regclass), 0))::bigint"#,
    )
    .fetch_one(&mut *stat_conn)
    .await?;
    drop(stat_conn);

    // 1. GET /api/global-config/sessions-without-sso -> 2 distinct people (OWNER + EDITOR)
    let (st, body) = send_json(
        &h.app,
        Method::GET,
        "/api/global-config/sessions-without-sso",
        Some(&h.master_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "peopleCount": 2 }));

    // 2. GET /api/global-config/saved-sign-in-settings -> 3 people (OWNER, EDITOR, TARGET)
    let (st, body) = send_json(
        &h.app,
        Method::GET,
        "/api/global-config/saved-sign-in-settings",
        Some(&h.master_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "peopleCount": 3 }));

    // 3. POST /api/global-config/sessions-without-sso/end -> 3 sessions ended, ZERO User writes!
    let (st, body) = send_json(
        &h.app,
        Method::POST,
        "/api/global-config/sessions-without-sso/end",
        Some(&h.master_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "sessionsEnded": 3 }));

    // Verify "File" was NEVER scanned by any of the three SQL-backed endpoints.
    let mut stat_after_conn = pool.acquire().await?;
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(&mut *stat_after_conn)
        .await?;
    sqlx::query("SELECT pg_stat_clear_snapshot()")
        .execute(&mut *stat_after_conn)
        .await?;
    let file_scans_after: i64 = sqlx::query_scalar(
        r#"SELECT (COALESCE(pg_stat_get_numscans('"File"'::regclass), 0)
                  + COALESCE((SELECT SUM(pg_stat_get_numscans(indexrelid)) FROM pg_index WHERE indrelid = '"File"'::regclass), 0))::bigint"#,
    )
    .fetch_one(&mut *stat_after_conn)
    .await?;
    drop(stat_after_conn);
    assert_eq!(
        file_scans_after, file_scans_before,
        "global_config_* endpoints must never scan \"File\" rows"
    );

    // Verify OWNER's User row was untouched by /sessions-without-sso/end (no lost-update overwrite).
    let (owner_ver_after, owner_upd_after): (i32, chrono::DateTime<Utc>) =
        sqlx::query_as(r#"SELECT "version", "updatedAt" FROM "User" WHERE "_id" = $1"#)
            .bind(parse_id(OWNER)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(owner_ver_after, owner_ver_before);
    assert_eq!(owner_upd_after, owner_upd_before);

    // Verify exact revocation states and reasons.
    let session_state = |sid: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (bool, Option<String>)>(
                r#"SELECT "isRevoked", "revokedReason" FROM "UserSession" WHERE "_id" = $1"#,
            )
            .bind(sid)
            .fetch_one(&pool)
            .await
        }
    };
    assert_eq!(session_state(master_sess).await?, (false, None));
    assert_eq!(session_state(owner_sso).await?, (false, None));
    assert_eq!(
        session_state(owner_pw_1).await?,
        (true, Some(SIGNED_IN_WITHOUT_SSO_REASON.to_string()))
    );
    assert_eq!(
        session_state(owner_pw_2).await?,
        (true, Some(SIGNED_IN_WITHOUT_SSO_REASON.to_string()))
    );
    assert_eq!(
        session_state(editor_pw).await?,
        (true, Some(SIGNED_IN_WITHOUT_SSO_REASON.to_string()))
    );

    // 4. Unrelated PgCoreStore::upsert_user on OWNER (whose snapshot has sessions_without_sso == 0)
    //    must NEVER revoke a concurrently created live non-SSO session!
    let mut owner_snapshot = store.get_user(OWNER).await?.ok_or("owner")?;
    assert_eq!(owner_snapshot.sessions_without_sso, 0);
    let concurrent_sess = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "userId", "refreshToken", "refreshTokenExpiresAt",
           "isRevoked", "additionalInfo", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, now() + interval '7 days', false,
                   '{"isGlobalLogin": true}'::jsonb, 1, now(), now())"#,
    )
    .bind(concurrent_sess)
    .bind(parse_id(OWNER)?)
    .bind(Uuid::new_v4().simple().to_string())
    .execute(&pool)
    .await?;
    owner_snapshot.name = "Owner Updated Concurrently".to_string();
    store.upsert_user(owner_snapshot).await?;
    assert_eq!(
        session_state(concurrent_sess).await?,
        (false, None),
        "unrelated upsert_user must never revoke a newly opened non-SSO session"
    );

    // 5. POST /api/global-config/saved-sign-in-settings/clear clears the 3 covered people
    //    (OWNER, EDITOR, TARGET) AND explicitly revokes OWNER's concurrent non-SSO session
    //    with SignInSettingsCleared's reason.
    confirm_master(&h).await?;
    let (st, body) = send_json(
        &h.app,
        Method::POST,
        "/api/global-config/saved-sign-in-settings/clear",
        Some(&h.master_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "peopleCleared": 3 }));
    assert_eq!(
        session_state(concurrent_sess).await?,
        (true, Some(SIGN_IN_SETTINGS_CLEARED_REASON.to_string()))
    );
    assert_eq!(session_state(owner_sso).await?, (false, None));
    assert_eq!(session_state(master_sess).await?, (false, None));

    // Remaining saved count is 0.
    let (st, body) = send_json(
        &h.app,
        Method::GET,
        "/api/global-config/saved-sign-in-settings",
        Some(&h.master_jwt),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "peopleCount": 0 }));
    Ok(())
}

/// Regression test for `#16345` (`R2-T2-01`) + broken `UsedBy` SQL (`R2-T2-04`):
/// - All 6 routes in `projects/names_impact.rs` enforce real model & label RBAC via `PgService`.
/// - Label-scoped viewers observe accurate `hiddenCount` and `isTakenByUnreadable`, never
///   learning unreadable Incident titles, StatusPage names, Monitor names, or SLO names.
/// - Narrowly-scoped API keys (e.g. `ReadLabel` only) are refused on unreadable kinds (`404`/`422`)
///   and receive `hiddenCount > 0` with empty `rows` for unreadable referring records.
/// - `ServiceMonitors` (`"MonitorService"`) and `MonitorSlos` (`"ServiceLevelObjectiveMonitor"`)
///   return real counts and caller-visible rows instead of silently swallowing SQL errors.
#[tokio::test]
async fn names_impact_routes_enforce_model_and_label_rbac_and_fix_used_by_sql() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let owner_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireUniqueNames")
           VALUES ($1, 1, 'RBAC Names Proj', 'rbac-names-proj', true)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (uid, email, slug) in [
        (owner_id, "owner-rbac@example.test", "owner-rbac"),
        (viewer_id, "viewer-rbac@example.test", "viewer-rbac"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin", "isEmailVerified")
               VALUES ($1, 1, $2, $3, $3, false, true)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    let label_public = Uuid::new_v4();
    let label_secret = Uuid::new_v4();
    for (lid, name, slug) in [
        (label_public, "Public", "public"),
        (label_secret, "Secret", "secret"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "isArchived")
               VALUES ($1, 1, $2, $3, $4, '#112233', false)"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    let ms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isArchived", "priority")
           VALUES ($1, 1, $2, 'Op', 'op', '#00ff00', true, false, 1)"#,
    )
    .bind(ms_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let mon_pub_1 = Uuid::new_v4();
    let mon_pub_2 = Uuid::new_v4();
    let mon_mixed_pub = Uuid::new_v4();
    let mon_mixed_sec = Uuid::new_v4();
    let mon_sec_1 = Uuid::new_v4();
    let mon_sec_2 = Uuid::new_v4();
    for (mid, name, slug, label_id) in [
        (mon_pub_1, "Shared Public", "shared-pub-1", label_public),
        (
            mon_pub_2,
            "  shared   public ",
            "shared-pub-2",
            label_public,
        ),
        (mon_mixed_pub, "Mixed Twin", "mixed-pub", label_public),
        (mon_mixed_sec, "mixed twin", "mixed-sec", label_secret),
        (mon_sec_1, "Secret Twin", "sec-twin-1", label_secret),
        (mon_sec_2, "secret twin", "sec-twin-2", label_secret),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'API', $5)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(ms_id)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(mid)
            .bind(label_id)
            .execute(&pool)
            .await?;
    }

    let sp_public = Uuid::new_v4();
    let sp_secret = Uuid::new_v4();
    let sp_secret_dup = Uuid::new_v4();
    for (spid, name, slug, label_id) in [
        (sp_public, "Public Status", "public-sp", label_public),
        (
            sp_secret,
            "Confidential Status",
            "secret-sp-1",
            label_secret,
        ),
        (
            sp_secret_dup,
            "confidential status",
            "secret-sp-2",
            label_secret,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(spid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#)
            .bind(spid)
            .bind(label_id)
            .execute(&pool)
            .await?;
    }
    for (spid, display) in [(sp_public, "Public Res"), (sp_secret, "Secret Res")] {
        sqlx::query(
            r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
               VALUES ($1, 1, $2, $3, $4, $5, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(spid)
        .bind(mon_pub_1)
        .bind(display)
        .execute(&pool)
        .await?;
    }

    // Seed Service + MonitorService join rows (proving R2-T2-04 fix + label RBAC)
    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Payments', 'payments', false)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for mid in [mon_pub_1, mon_mixed_sec] {
        sqlx::query(r#"INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ($1, $2)"#)
            .bind(mid)
            .bind(svc_id)
            .execute(&pool)
            .await?;
    }

    // Seed SLO + ServiceLevelObjectiveMonitor join row (proving R2-T2-04 fix)
    let slo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "atRiskThresholdPercentage", "deploymentsAllowed", "isArchived", "isEnabled",
               "multiMonitorMode", "sliType", "sloStatus", "targetPercentage", "windowDays", "windowType")
           VALUES ($1, 1, $2, 'Checkout SLO', 'checkout-slo', 10.0, true, false, true, 'All', 'MonitorAvailability', 'Healthy', 99.9, 30, 'Rolling')"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(slo_id)
    .bind(mon_pub_1)
    .execute(&pool)
    .await?;

    // Seed Incident with confidential title under label_secret
    let inc_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, true)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let inc_secret = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'CEO Confidential Breach', 'ceo-breach', $3, $4)"#,
    )
    .bind(inc_secret)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(inc_secret)
        .bind(label_secret)
        .execute(&pool)
        .await?;

    // Wire auth: Owner, Label-scoped Viewer, and ReadLabel-only API Key
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: vec!["CurrentUser".into(), "User".into()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        &pid,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let pub_label_str = label_public.to_string();
    resolver.set_user_global_permissions(
        viewer_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: vec!["CurrentUser".into(), "User".into()],
        },
    );
    resolver.set_user_tenant_permissions(
        viewer_id.to_string(),
        &pid,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectUser"),
                UserPermission::allow("ReadProjectLabel"),
                UserPermission::allow("ReadService"),
                UserPermission::allow("ReadProjectMonitor")
                    .with_labels(vec![pub_label_str.clone()]),
                UserPermission::allow("ReadProjectStatusPage")
                    .with_labels(vec![pub_label_str.clone()]),
                UserPermission::allow("ReadProjectIncident").with_labels(vec![pub_label_str]),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let api_key_uuid = Uuid::new_v4();
    resolver.add_project_api_key(
        api_key_uuid,
        &pid,
        Uuid::new_v4().to_string(),
        "ReadLabelOnlyKey",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectLabel")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );

    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        session_id: Some("sess-owner-rbac".into()),
        is_master_admin: false,
        exp: None,
    })?;
    let viewer_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id.to_string(),
        session_id: Some("sess-viewer-rbac".into()),
        is_master_admin: false,
        exp: None,
    })?;

    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENCRYPTION_SECRET));
    let state =
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), resolver, store);
    let app = build_router(Arc::new(state));

    let send_api_key = |method: Method, uri: &str, body: Option<Value>| {
        let app = app.clone();
        let pid = pid.clone();
        let key = api_key_uuid.to_string();
        let uri = uri.to_string();
        async move {
            let mut builder = Request::builder()
                .method(method)
                .uri(&uri)
                .header("apikey", key)
                .header(HEADER_PROJECT_ID, pid);
            let req = if let Some(v) = body {
                builder = builder.header("content-type", "application/json");
                builder.body(Body::from(serde_json::to_vec(&v)?))?
            } else {
                builder.body(Body::empty())?
            };
            let resp = app.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<_, Box<dyn std::error::Error>>((status, val))
        }
    };

    // 1. GET /api/used-by/monitor/{mon_pub_1}: Owner sees all (including MonitorSlos!),
    //    label_viewer gets hiddenCount = 1 for StatusPage and hiddenCount = 1 for MonitorSlos.
    let (st, owner_used) = send_json(
        &app,
        Method::GET,
        &format!("/api/used-by/monitor/{mon_pub_1}"),
        Some(&owner_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{owner_used}");
    let owner_sp = owner_used["groups"]
        .as_array()
        .and_then(|g| g.iter().find(|x| x["relation"] == "MonitorStatusPages"))
        .ok_or("owner MonitorStatusPages")?;
    assert_eq!(owner_sp["count"], 2);
    assert_eq!(owner_sp["hiddenCount"], 0);
    let owner_slo = owner_used["groups"]
        .as_array()
        .and_then(|g| g.iter().find(|x| x["relation"] == "MonitorSlos"))
        .ok_or("owner MonitorSlos")?;
    assert_eq!(
        owner_slo["count"], 1,
        "MonitorSlos SQL must join ServiceLevelObjectiveMonitor"
    );
    assert_eq!(owner_slo["rows"][0]["id"], slo_id.to_string());
    assert_eq!(owner_slo["rows"][0]["name"], "Checkout SLO");

    let (st, viewer_used) = send_json(
        &app,
        Method::GET,
        &format!("/api/used-by/monitor/{mon_pub_1}"),
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{viewer_used}");
    let viewer_used_text = viewer_used.to_string();
    assert!(
        !viewer_used_text.contains("Confidential Status"),
        "{viewer_used}"
    );
    assert!(!viewer_used_text.contains("Checkout SLO"), "{viewer_used}");
    let viewer_sp = viewer_used["groups"]
        .as_array()
        .and_then(|g| g.iter().find(|x| x["relation"] == "MonitorStatusPages"))
        .ok_or("viewer MonitorStatusPages")?;
    assert_eq!(viewer_sp["count"], 1);
    assert_eq!(viewer_sp["hiddenCount"], 1);
    assert_eq!(viewer_sp["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(viewer_sp["rows"][0]["id"], sp_public.to_string());
    let viewer_slo = viewer_used["groups"]
        .as_array()
        .and_then(|g| g.iter().find(|x| x["relation"] == "MonitorSlos"))
        .ok_or("viewer MonitorSlos")?;
    assert_eq!(viewer_slo["count"], 0);
    assert_eq!(viewer_slo["hiddenCount"], 1);
    assert_eq!(viewer_slo["rows"].as_array().map(Vec::len), Some(0));

    // Unreadable target monitor -> 404 for both label_viewer and ReadLabel-only API key
    let (st, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/used-by/monitor/{mon_mixed_sec}"),
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send_api_key(
        Method::GET,
        &format!("/api/used-by/monitor/{mon_pub_1}"),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 2. GET /api/used-by/monitor/{mon_pub_1}/MonitorStatusPages respects label RBAC
    let (st, viewer_page) = send_json(
        &app,
        Method::GET,
        &format!("/api/used-by/monitor/{mon_pub_1}/MonitorStatusPages?skip=0&limit=10"),
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{viewer_page}");
    assert_eq!(viewer_page["count"], 1);
    assert_eq!(viewer_page["hiddenCount"], 1);
    assert_eq!(viewer_page["rows"].as_array().map(Vec::len), Some(1));
    assert_eq!(viewer_page["rows"][0]["id"], sp_public.to_string());

    // 3. POST /api/used-by/monitor bulk summary counts only caller-readable target monitors
    let (st, viewer_bulk) = send_json(
        &app,
        Method::POST,
        "/api/used-by/monitor",
        Some(&viewer_jwt),
        Some(&pid),
        Some(json!({ "recordIds": [mon_pub_1.to_string(), mon_mixed_sec.to_string()] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{viewer_bulk}");
    assert_eq!(viewer_bulk["recordCount"], 1);
    let bulk_sp = viewer_bulk["groups"]
        .as_array()
        .and_then(|g| g.iter().find(|x| x["relation"] == "MonitorStatusPages"))
        .ok_or("bulk MonitorStatusPages")?;
    assert_eq!(bulk_sp["count"], 1);
    assert_eq!(bulk_sp["hiddenCount"], 1);

    let (st, key_bulk) = send_api_key(
        Method::POST,
        "/api/used-by/monitor",
        Some(json!({ "recordIds": [mon_pub_1.to_string()] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{key_bulk}");
    assert_eq!(key_bulk["recordCount"], 0);

    // 4. GET /api/used-by/service/{svc_id}: ServiceMonitors joins MonitorService + enforces label RBAC
    let (st, owner_svc) = send_json(
        &app,
        Method::GET,
        &format!("/api/used-by/service/{svc_id}"),
        Some(&owner_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{owner_svc}");
    let owner_sm = owner_svc["groups"]
        .as_array()
        .and_then(|g| g.iter().find(|x| x["relation"] == "ServiceMonitors"))
        .ok_or("owner ServiceMonitors")?;
    assert_eq!(
        owner_sm["count"], 2,
        "ServiceMonitors SQL must join MonitorService"
    );
    assert_eq!(owner_sm["hiddenCount"], 0);

    let (st, viewer_svc) = send_json(
        &app,
        Method::GET,
        &format!("/api/used-by/service/{svc_id}"),
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{viewer_svc}");
    let viewer_sm = viewer_svc["groups"]
        .as_array()
        .and_then(|g| g.iter().find(|x| x["relation"] == "ServiceMonitors"))
        .ok_or("viewer ServiceMonitors")?;
    assert_eq!(viewer_sm["count"], 1);
    assert_eq!(viewer_sm["hiddenCount"], 1);
    assert_eq!(viewer_sm["rows"][0]["id"], mon_pub_1.to_string());

    // 5. GET /api/used-by/label/{label_secret} as ReadLabel-only API key: NEVER leaks private Incident title
    let (st, key_lbl) = send_api_key(
        Method::GET,
        &format!("/api/used-by/label/{label_secret}"),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{key_lbl}");
    assert!(
        !key_lbl.to_string().contains("CEO Confidential Breach"),
        "{key_lbl}"
    );
    let lbl_inc = key_lbl["groups"]
        .as_array()
        .and_then(|g| g.iter().find(|x| x["relation"] == "LabelIncidents"))
        .ok_or("LabelIncidents")?;
    assert_eq!(lbl_inc["count"], 0);
    assert_eq!(lbl_inc["hiddenCount"], 1);
    assert_eq!(lbl_inc["rows"].as_array().map(Vec::len), Some(0));

    // 6. GET /api/unique-names/check: API key lacking ReadMonitor gets 422;
    //    label_viewer checking unreadable monitor gets isTakenByUnreadable = true when required,
    //    false when not required, and never sees takenBy.
    let (st, _) = send_api_key(
        Method::GET,
        "/api/unique-names/check?tableName=Monitor&name=Shared%20Public",
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, chk_unreadable_req) = send_json(
        &app,
        Method::GET,
        "/api/unique-names/check?tableName=Monitor&name=Secret%20Twin",
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{chk_unreadable_req}");
    assert_eq!(chk_unreadable_req["isRequired"], json!(true));
    assert!(chk_unreadable_req["takenBy"].is_null());
    assert_eq!(chk_unreadable_req["isTakenByUnreadable"], json!(true));

    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = false WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let (st, chk_unreadable_opt) = send_json(
        &app,
        Method::GET,
        "/api/unique-names/check?tableName=Monitor&name=Secret%20Twin",
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{chk_unreadable_opt}");
    assert_eq!(chk_unreadable_opt["isRequired"], json!(false));
    assert!(chk_unreadable_opt["takenBy"].is_null());
    assert_eq!(chk_unreadable_opt["isTakenByUnreadable"], json!(false));
    sqlx::query(r#"UPDATE "Project" SET "requireUniqueNames" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    let (st, chk_readable) = send_json(
        &app,
        Method::GET,
        "/api/unique-names/check?tableName=Monitor&name=Shared%20Public",
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{chk_readable}");
    assert_eq!(chk_readable["takenBy"]["id"], json!(mon_pub_1.to_string()));
    assert_eq!(chk_readable["isTakenByUnreadable"], json!(false));

    // 7. GET /api/unique-names/duplicates: skips unreadable tables and omits unreadable records
    let (st, key_dups) = send_api_key(Method::GET, "/api/unique-names/duplicates", None).await?;
    assert_eq!(st, StatusCode::OK, "{key_dups}");
    assert_eq!(key_dups["kinds"], json!([]));

    let (st, viewer_dups) = send_json(
        &app,
        Method::GET,
        "/api/unique-names/duplicates",
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{viewer_dups}");
    let viewer_dups_text = viewer_dups.to_string();
    assert!(!viewer_dups_text.contains("Secret Twin"), "{viewer_dups}");
    assert!(
        !viewer_dups_text.contains("Confidential Status"),
        "{viewer_dups}"
    );
    assert!(
        !viewer_dups_text.contains(&mon_mixed_sec.to_string()),
        "{viewer_dups}"
    );
    assert!(
        viewer_dups_text.contains(&mon_pub_1.to_string()),
        "{viewer_dups}"
    );
    assert!(
        viewer_dups_text.contains(&mon_mixed_pub.to_string()),
        "{viewer_dups}"
    );

    // 8. GET /api/shared-names/{kind}: refuses unreadable kind (422) and hides singleton twins
    let (st, _) = send_api_key(Method::GET, "/api/shared-names/Monitor", None).await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = send_api_key(Method::GET, "/api/shared-names/team", None).await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, viewer_shared) = send_json(
        &app,
        Method::GET,
        "/api/shared-names/Monitor",
        Some(&viewer_jwt),
        Some(&pid),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{viewer_shared}");
    let groups = viewer_shared["groups"].as_array().ok_or("groups array")?;
    assert_eq!(
        groups.len(),
        1,
        "only the 2-readable-record twin group should appear: {viewer_shared}"
    );
    let g0_text = groups[0].to_string();
    assert!(g0_text.contains(&mon_pub_1.to_string()));
    assert!(g0_text.contains(&mon_pub_2.to_string()));
    assert!(!viewer_shared
        .to_string()
        .contains(&mon_mixed_pub.to_string()));
    assert!(!viewer_shared.to_string().contains(&mon_sec_1.to_string()));

    Ok(())
}

/// Regression test for `#16544` (`R3-T2-02`):
/// Restricted Project API Keys (holding only `ReadProjectMonitor` + unconditional `ProjectApiKey`),
/// project members with a `Block` on `ReadProjectTeam` / `ReadEmailLog` / `RemoveProjectTeamMembers`,
/// and `Owned`-scoped callers cannot enumerate project members, server accounts, failed invitation
/// email logs, project numbering/retention, or unreadable team names across `TeamMemberAPI`.
#[tokio::test]
async fn r3_t2_02_team_member_api_blocks_api_key_blocked_member_and_unreadable_teams() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let blocked_member_id = Uuid::new_v4();
    let owned_remover_blocked_read_id = Uuid::new_v4();
    let owned_remover_blocked_delete_id = Uuid::new_v4();
    let target_pending_id = Uuid::new_v4();
    let server_outsider_id = Uuid::new_v4();
    let team_alpha = Uuid::new_v4();
    let team_secret = Uuid::new_v4();
    let team_foreign = Uuid::new_v4();

    for (pid, name, slug) in [
        (project_id, "Secure Org", "secure-org"),
        (other_project_id, "Foreign Org", "foreign-org"),
    ] {
        sqlx::query(r#"INSERT INTO "Project" ("_id", name, slug, version) VALUES ($1, $2, $3, 1)"#)
            .bind(pid)
            .bind(name)
            .bind(slug)
            .execute(&pool)
            .await?;
    }

    // Enable self-hosted server-wide account suggestions so we verify restricted keys / blocked
    // members / API keys cannot enumerate server-wide accounts either.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "suggestServerAccountsWhenInviting", version)
           VALUES ('00000000-0000-0000-0000-000000000000', true, 1)
           ON CONFLICT ("_id") DO UPDATE SET "suggestServerAccountsWhenInviting" = true"#,
    )
    .execute(&pool)
    .await?;

    for (uid, email, name, slug) in [
        (owner_id, "alice@secure.test", "Alice Owner", "alice-owner"),
        (
            blocked_member_id,
            "blocked@secure.test",
            "Blocked Member",
            "blocked-member",
        ),
        (
            owned_remover_blocked_read_id,
            "owned-noread@secure.test",
            "Owned NoRead",
            "owned-noread",
        ),
        (
            owned_remover_blocked_delete_id,
            "owned-blockdel@secure.test",
            "Owned BlockDel",
            "owned-blockdel",
        ),
        (
            target_pending_id,
            "bob@secure.test",
            "Bob Secret",
            "bob-secret",
        ),
        (
            server_outsider_id,
            "outsider@secure.test",
            "Server Outsider",
            "server-outsider",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", email, name, slug, version) VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    for (tid, pid, name, slug) in [
        (team_alpha, project_id, "Alpha Team", "alpha-team-r3"),
        (
            team_secret,
            project_id,
            "Executive Security Team",
            "exec-sec-r3",
        ),
        (
            team_foreign,
            other_project_id,
            "Foreign Team",
            "foreign-team-r3",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", name, slug, version) VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(tid)
        .bind(pid)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    // Seed memberships: owner + target in both Alpha and Executive Security teams.
    for (tid, uid, accepted) in [
        (team_alpha, owner_id, true),
        (team_alpha, blocked_member_id, true),
        (team_alpha, owned_remover_blocked_read_id, true),
        (team_alpha, owned_remover_blocked_delete_id, true),
        (team_alpha, target_pending_id, false),
        (team_secret, target_pending_id, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail", version)
               VALUES ($1, $2, $3, $4, $5, 'Bob Invitee', 'bob@secure.test', 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(tid)
        .bind(uid)
        .bind(accepted)
        .execute(&pool)
        .await?;
    }

    // Grant TeamOwnerUser on team_alpha for both owned-remover users.
    for uid in [
        owned_remover_blocked_read_id,
        owned_remover_blocked_delete_id,
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamOwnerUser" ("_id", "projectId", "ownedTeamId", "userId", version)
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_alpha)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // Seed a failed invitation EmailLog for target_pending_id.
    sqlx::query(
        r#"INSERT INTO "EmailLog" ("_id", "projectId", "userId", "toEmail", subject, status, "statusMessage", "templateType", version)
           VALUES ($1, $2, $3, 'bob@secure.test', 'Invite', 'Error', '550 SMTP auth leak', 'InviteMember', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(target_pending_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("r3-t2-02-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    // 1. Restricted Project API Key holding ONLY ReadProjectMonitor + unconditional ProjectApiKey.
    let restricted_key = Uuid::new_v4();
    let restricted_key_str = restricted_key.to_string();
    resolver.add_project_api_key(
        restricted_key,
        project_id.to_string(),
        Uuid::new_v4().to_string(),
        "Restricted Monitor Key",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ReadProjectMonitor"),
                UserPermission::allow("ProjectApiKey"),
            ],
        },
        false,
    );
    // 2. Owner-level Project API Key (to verify server-wide accounts are still never returned to API keys).
    let owner_key = Uuid::new_v4();
    let owner_key_str = owner_key.to_string();
    resolver.add_project_api_key(
        owner_key,
        project_id.to_string(),
        Uuid::new_v4().to_string(),
        "Owner API Key",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectApiKey"),
            ],
        },
        false,
    );
    // 3. Project member explicitly blocked on ReadProjectTeam, ReadEmailLog, and InviteProjectTeamMembers.
    for uid in [
        owner_id,
        blocked_member_id,
        owned_remover_blocked_read_id,
        owned_remover_blocked_delete_id,
    ] {
        resolver.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
    }
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectUser"),
            ],
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        blocked_member_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::allow("ProjectUser"),
                UserPermission::block("ReadProjectTeam"),
                UserPermission::block("ReadEmailLog"),
                UserPermission::block("InviteProjectTeamMembers"),
            ],
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        owned_remover_blocked_read_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ProjectUser"),
                UserPermission::block("ReadProjectTeam"),
                UserPermission::allow("RemoveProjectTeamMembers")
                    .with_scope(PermissionScope::Owned)
                    .with_team(team_alpha.to_string(), Some("Alpha Team")),
            ],
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        owned_remover_blocked_delete_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![
                UserPermission::allow("ReadProjectTeam"),
                UserPermission::allow("RemoveProjectTeamMembers"),
                UserPermission::block("RemoveProjectTeamMembers"),
            ],
        },
        Vec::new(),
    );

    let sign_user = |uid: Uuid| {
        resolver.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })
    };
    let owner_jwt = sign_user(owner_id)?;
    let blocked_jwt = sign_user(blocked_member_id)?;
    let owned_noread_jwt = sign_user(owned_remover_blocked_read_id)?;
    let owned_blockdel_jwt = sign_user(owned_remover_blocked_delete_id)?;

    let app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        resolver,
        Arc::new(PgCoreStore::new(pool.clone())),
    )));

    let pid_str = project_id.to_string();
    let send_with_key = |method: Method, uri: &str, key: &str, body: Option<Value>| {
        let app = app.clone();
        let pid_str = pid_str.clone();
        let uri = uri.to_string();
        let key = key.to_string();
        async move {
            let mut builder = Request::builder()
                .method(method)
                .uri(&uri)
                .header("apikey", key)
                .header(HEADER_PROJECT_ID, pid_str);
            let req_body = if let Some(payload) = body {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&payload)?)
            } else {
                Body::empty()
            };
            let resp = app.oneshot(builder.body(req_body)?).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let val = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes)?
            };
            Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((status, val))
        }
    };

    // A. Restricted Project API Key (ReadProjectMonitor + ProjectApiKey ONLY):
    let (st, _) = send_with_key(
        Method::POST,
        "/api/team-member/invite-suggestions",
        &restricted_key_str,
        Some(json!({ "text": "secure.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = send_with_key(
        Method::POST,
        "/api/team-member/search-members",
        &restricted_key_str,
        Some(json!({ "text": "secure.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, key_emails) = send_with_key(
        Method::POST,
        "/api/team-member/invitation-emails-not-sent",
        &restricted_key_str,
        Some(json!({ "userIds": [target_pending_id] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{key_emails}");
    assert_eq!(key_emails["people"], json!([]));

    let (st, key_reach) = send_with_key(
        Method::POST,
        "/api/team-member/project-removal-reach",
        &restricted_key_str,
        Some(json!({ "userIds": [target_pending_id] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{key_reach}");
    assert_eq!(key_reach["people"][0]["teamNames"], json!([]));
    assert_eq!(key_reach["people"][0]["hiddenTeamCount"], json!(2));
    assert_eq!(key_reach["people"][0]["hasTeamInReach"], json!(false));
    assert!(!key_reach.to_string().contains("Executive Security Team"));

    // Project numbering and resolved-record-retention follow Project.incidentNumbersStartAt /
    // incidentRetentionInDays schema read permissions (which include ProjectApiKey), while
    // telemetry-retention-limits keeps the narrower defaultTelemetryRetentionInDays list.
    for uri in [
        format!("/api/project/{project_id}/numbering"),
        format!("/api/project/{project_id}/resolved-record-retention"),
    ] {
        let (st, _) = send_with_key(Method::GET, &uri, &restricted_key_str, None).await?;
        assert_eq!(st, StatusCode::OK, "{uri}");
    }
    let (st, _) = send_with_key(
        Method::GET,
        &format!("/api/project/{project_id}/telemetry-retention-limits"),
        &restricted_key_str,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // B. Owner-level API key still cannot enumerate server-wide accounts on invite-suggestions,
    //    and foreign teamId is rejected with 400.
    let (st, owner_key_sug) = send_with_key(
        Method::POST,
        "/api/team-member/invite-suggestions",
        &owner_key_str,
        Some(json!({ "text": "secure.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{owner_key_sug}");
    assert!(
        !owner_key_sug.to_string().contains("outsider@secure.test"),
        "API key must never enumerate server-wide accounts: {owner_key_sug}"
    );
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/team-member/invite-suggestions",
        Some(&owner_jwt),
        Some(&pid_str),
        Some(json!({ "text": "secure.test", "teamId": team_foreign })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // C. Member with explicit Block on ReadProjectTeam & ReadEmailLog (despite ProjectMember + ProjectUser):
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/team-member/invite-suggestions",
        Some(&blocked_jwt),
        Some(&pid_str),
        Some(json!({ "text": "secure.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/api/team-member/search-members",
        Some(&blocked_jwt),
        Some(&pid_str),
        Some(json!({ "text": "secure.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, blocked_emails) = send_json(
        &app,
        Method::POST,
        "/api/team-member/invitation-emails-not-sent",
        Some(&blocked_jwt),
        Some(&pid_str),
        Some(json!({ "userIds": [target_pending_id] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{blocked_emails}");
    assert_eq!(blocked_emails["people"], json!([]));

    let (st, blocked_reach) = send_json(
        &app,
        Method::POST,
        "/api/team-member/project-removal-reach",
        Some(&blocked_jwt),
        Some(&pid_str),
        Some(json!({ "userIds": [target_pending_id] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{blocked_reach}");
    assert_eq!(blocked_reach["people"][0]["teamNames"], json!([]));
    assert_eq!(blocked_reach["people"][0]["hiddenTeamCount"], json!(2));
    assert!(!blocked_reach
        .to_string()
        .contains("Executive Security Team"));

    // D. Owned-scoped remover with Block on ReadProjectTeam cannot leak team names or delete reach.
    let (st, owned_noread_reach) = send_json(
        &app,
        Method::POST,
        "/api/team-member/project-removal-reach",
        Some(&owned_noread_jwt),
        Some(&pid_str),
        Some(json!({ "userIds": [target_pending_id] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{owned_noread_reach}");
    assert_eq!(owned_noread_reach["people"][0]["teamNames"], json!([]));
    assert_eq!(owned_noread_reach["people"][0]["hiddenTeamCount"], json!(2));
    assert_eq!(
        owned_noread_reach["people"][0]["hasTeamInReach"],
        json!(false)
    );

    // E. Block on RemoveProjectTeamMembers overrides allow row in project-removal-reach.
    let (st, blockdel_reach) = send_json(
        &app,
        Method::POST,
        "/api/team-member/project-removal-reach",
        Some(&owned_blockdel_jwt),
        Some(&pid_str),
        Some(json!({ "userIds": [target_pending_id] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{blockdel_reach}");
    assert_eq!(blockdel_reach["people"][0]["hasTeamInReach"], json!(false));
    assert_eq!(
        blockdel_reach["people"][0]["teamNames"],
        json!(["Alpha Team", "Executive Security Team"])
    );

    Ok(())
}
