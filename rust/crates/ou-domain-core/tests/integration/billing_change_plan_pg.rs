//! Live PostgreSQL integration tests for card-billed plan changes through
//! `PUT /api/project/:id/change-plan` and `PUT /api/project/:id/admin-change-plan` (`#15578`):
//! - refuses a project with no usage (metered) subscription (`NO_USAGE_SUBSCRIPTION_MESSAGE`),
//! - sends stored seats when positive, else the project's unique `TeamMember` count,
//! - reads back both flat and metered subscription statuses from the provider and writes each
//!   column only when read,
//! - lets provider `trial_ends_at` win, leaves no-trial rows `NULL`, and closes a stale future
//!   trial when `endTrialAt: null` is sent and the provider returns no trial,
//! - resumes a lapsed project's set-aside probes (`ProjectsServedAgain`: `MonitorProbe`,
//!   `NetworkDevice`, `DataStore`, and Valkey/cache pending-work hints), leaving disabled or
//!   later-due probes and already-served projects untouched.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, PgAuthResolver, PgAuthSettings, ProjectAuthState,
    UserSessionClaims, HEADER_PROJECT_ID,
};
use ou_billing::{
    BillingError, BillingProvider, BillingSubscription, ChangePlanOutcome, ChangePlanRequest,
    ExtendTrialRequest, Invoice, InvoiceCharge, InvoicePaymentResult, MeteredPlanPrice,
    MeteredSubscription, MeteredUsageWriteOptions, NewCustomer, PaymentMethod, PlanSubscription,
    SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec, SubscriptionPlans,
    SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, PlanType, RbacEngine, RecordingAuditEmitter,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::billing_projects::NO_USAGE_SUBSCRIPTION_MESSAGE;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::probe_pending_work::{self, ProbePendingWork};
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, UserStore as _};
use ou_model_hooks::api_key::ApiKeyHooks;
use ou_model_hooks::HookCache;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const JWT_SECRET: &str = "billing-change-plan-pg-secret";
const USER_ID: &str = "a1000000-0000-4000-8000-000000000001";
const USER_2: &str = "a1000000-0000-4000-8000-000000000002";
const USER_3: &str = "a1000000-0000-4000-8000-000000000003";
const USER_4: &str = "a1000000-0000-4000-8000-000000000004";

#[derive(Debug, Clone)]
struct RecordedChangePlan {
    subscription_id: String,
    metered_subscription_id: Option<String>,
    plan_name: String,
    quantity: u64,
    is_yearly: bool,
    end_trial_at: Option<DateTime<Utc>>,
    require_payment_method: bool,
}

#[derive(Debug, Clone)]
struct RecordedExtendTrial {
    subscription_id: String,
    metered_subscription_id: Option<String>,
    trial_ends_at: DateTime<Utc>,
}

#[derive(Debug, Default)]
struct FakeStripeState {
    has_payment_methods: bool,
    next_subscription_id: Option<String>,
    next_metered_subscription_id: Option<String>,
    next_trial_ends_at: Option<DateTime<Utc>>,
    status_by_sub_id: HashMap<String, Result<SubscriptionStatus, String>>,
    calls: Vec<RecordedChangePlan>,
    extend_trial_calls: Vec<RecordedExtendTrial>,
}

#[derive(Debug, Default)]
pub(super) struct FakeStripe {
    state: Mutex<FakeStripeState>,
}

impl FakeStripe {
    pub(super) fn new(has_payment_methods: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakeStripeState {
                has_payment_methods,
                ..FakeStripeState::default()
            }),
        })
    }

    fn set_status(&self, sub_id: &str, status: SubscriptionStatus) {
        self.state
            .lock()
            .status_by_sub_id
            .insert(sub_id.to_string(), Ok(status));
    }

    fn fail_status(&self, sub_id: &str, message: &str) {
        self.state
            .lock()
            .status_by_sub_id
            .insert(sub_id.to_string(), Err(message.to_string()));
    }
}

#[async_trait]
impl BillingProvider for FakeStripe {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Ok("cus_1".to_string())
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
        request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        let mut st = self.state.lock();
        st.calls.push(RecordedChangePlan {
            subscription_id: request.subscription_id.to_string(),
            metered_subscription_id: request.metered_subscription_id.map(str::to_string),
            plan_name: request.new_plan.name().to_string(),
            quantity: request.quantity,
            is_yearly: request.is_yearly,
            end_trial_at: request.end_trial_at,
            require_payment_method: request.require_payment_method,
        });
        let sub_id = st
            .next_subscription_id
            .clone()
            .unwrap_or_else(|| request.subscription_id.to_string());
        let metered_id = st.next_metered_subscription_id.clone().unwrap_or_else(|| {
            request
                .metered_subscription_id
                .unwrap_or_default()
                .to_string()
        });
        Ok(ChangePlanOutcome {
            subscription_id: sub_id,
            metered_subscription_id: metered_id,
            trial_ends_at: st.next_trial_ends_at,
            subscription_ids_pending_cancellation: Vec::new(),
        })
    }
    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn extend_trial(&self, _: &str, _: u32, now_unix: i64) -> Result<i64, BillingError> {
        Ok(now_unix)
    }
    async fn extend_trial_to_date(
        &self,
        request: ExtendTrialRequest<'_>,
    ) -> Result<(), BillingError> {
        self.state
            .lock()
            .extend_trial_calls
            .push(RecordedExtendTrial {
                subscription_id: request.subscription_id.to_string(),
                metered_subscription_id: request.metered_subscription_id.map(str::to_string),
                trial_ends_at: request.trial_ends_at,
            });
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
            customer_id: "cus_1".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: None,
            collection_method: None,
        })
    }
    async fn get_subscription_status(&self, id: &str) -> Result<SubscriptionStatus, BillingError> {
        let st = self.state.lock();
        match st.status_by_sub_id.get(id) {
            Some(Ok(status)) => Ok(status.clone()),
            Some(Err(msg)) => Err(BillingError::StripeApi {
                status: 500,
                message: msg.clone(),
            }),
            None => Ok(SubscriptionStatus::Active),
        }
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
        Ok(self.state.lock().has_payment_methods)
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
    async fn get_invoice(&self, customer_id: &str, id: &str) -> Result<Invoice, BillingError> {
        Ok(Invoice {
            id: id.to_string(),
            amount: 100,
            currency_code: "usd".to_string(),
            subscription_id: None,
            status: "open".to_string(),
            downloadable_link: String::new(),
            customer_id: customer_id.to_string(),
            invoice_date: Utc::now(),
            invoice_number: None,
            payment_intent_id: None,
        })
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
}

pub(super) fn test_plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,20,18,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,80,72,3,14",
        ),
        (
            "SUBSCRIPTION_PLAN_ENTERPRISE",
            "Enterprise,price_ent_m,price_ent_y,-1,-1,4,14",
        ),
    ])
}

struct Harness {
    pool: PgPool,
    router: Router,
    cache: Arc<LocalCacheBackend>,
    auth: Arc<InMemoryAuthResolver>,
    owner_token: String,
    master_token: String,
}

impl Harness {
    async fn new(
        pool: PgPool,
        stripe: Arc<FakeStripe>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        for (uid, email) in [
            (USER_ID, "owner@acme.test"),
            (USER_2, "u2@acme.test"),
            (USER_3, "u3@acme.test"),
            (USER_4, "u4@acme.test"),
        ] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ($1::uuid, 1, 'User', $2, $1)"#,
            )
            .bind(uid)
            .bind(email)
            .execute(&pool)
            .await?;
        }
        let cache = Arc::new(LocalCacheBackend::new(64));
        let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
        auth.set_user_global_permissions(
            USER_ID,
            UserGlobalAccessPermission {
                project_ids: Vec::new(),
                global_permissions: vec!["User".to_string()],
            },
        );
        let owner_token = auth.sign_user_jwt(&UserSessionClaims {
            user_id: USER_ID.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?;
        let master_token = auth.sign_user_jwt(&UserSessionClaims {
            user_id: USER_ID.to_string(),
            is_master_admin: true,
            session_id: None,
            exp: None,
        })?;

        let cfg = CoreDomainConfig {
            billing_enabled: true,
            ..CoreDomainConfig::default()
        };
        let store = Arc::new(PgCoreStore::new(pool.clone()));
        let mut state = CoreDomainState::with_in_memory_providers(
            cfg,
            Arc::clone(&auth) as Arc<dyn ou_base_api::AuthResolver>,
            store,
        );
        state.subscription_plans = test_plans();
        state.billing_provider = Some(Arc::clone(&stripe) as Arc<dyn BillingProvider>);
        state.cache = Some(Arc::clone(&cache) as Arc<dyn CacheBackend>);
        let router = build_router(Arc::new(state));
        Ok(Self {
            pool,
            router,
            cache,
            auth,
            owner_token,
            master_token,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn seed_project(
        &self,
        name: &str,
        plan_id: &str,
        plan_name: &str,
        customer_id: Option<&str>,
        sub_id: Option<&str>,
        metered_sub_id: Option<&str>,
        flat_status: Option<&str>,
        metered_status: Option<&str>,
        seats: Option<i32>,
        trial_ends_at: Option<DateTime<Utc>>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let project_id = Uuid::new_v4();
        let slug = format!("proj-{}", project_id.simple());
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "version", "name", "slug",
                   "paymentProviderPlanId", "planName",
                   "paymentProviderCustomerId",
                   "paymentProviderSubscriptionId",
                   "paymentProviderMeteredSubscriptionId",
                   "paymentProviderSubscriptionStatus",
                   "paymentProviderMeteredSubscriptionStatus",
                   "paymentProviderSubscriptionSeats",
                   "trialEndsAt",
                   "isBlocked"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, false)"#,
        )
        .bind(project_id)
        .bind(name)
        .bind(&slug)
        .bind(plan_id)
        .bind(plan_name)
        .bind(customer_id)
        .bind(sub_id)
        .bind(metered_sub_id)
        .bind(flat_status)
        .bind(metered_status)
        .bind(seats)
        .bind(trial_ends_at)
        .execute(&self.pool)
        .await?;

        self.auth.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            current_plan: Some(PlanType::parse(plan_name).unwrap_or(PlanType::Growth)),
            is_subscription_unpaid: false,
            is_blocked: false,
            requires_sso: false,
        });
        self.auth.set_user_tenant_permissions(
            USER_ID,
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        Ok(project_id)
    }

    async fn put(
        &self,
        uri: &str,
        project_id: Option<Uuid>,
        master: bool,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let token = if master {
            &self.master_token
        } else {
            &self.owner_token
        };
        let mut req = Request::builder()
            .method(Method::PUT)
            .uri(uri)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"));
        if let Some(pid) = project_id {
            req = req.header(HEADER_PROJECT_ID, pid.to_string());
        }
        let resp = self
            .router
            .clone()
            .oneshot(req.body(Body::from(body.to_string()))?)
            .await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, json))
    }
}

#[tokio::test]
async fn card_plan_change_refuses_missing_usage_subscription_and_matches_node_seats_statuses_trial_and_probe_resume(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let stripe = FakeStripe::new(true);
    let h = Harness::new(pool.clone(), Arc::clone(&stripe)).await?;

    // -------------------------------------------------------------------------
    // 1. Missing metered/usage subscription is refused with Node's exact refusal.
    // -------------------------------------------------------------------------
    let no_metered = h
        .seed_project(
            "No Usage Sub",
            "price_growth_m",
            "Growth",
            Some("cus_1"),
            Some("sub_flat_only"),
            None,
            Some("active"),
            None,
            Some(2),
            None,
        )
        .await?;
    let (status, body) = h
        .put(
            &format!("/api/project/{no_metered}/change-plan"),
            Some(no_metered),
            false,
            json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], NO_USAGE_SUBSCRIPTION_MESSAGE);
    assert!(stripe.state.lock().calls.is_empty());

    // -------------------------------------------------------------------------
    // 2. Stored seats win over member count when positive; when NULL/0, unique
    //    TeamMember count is used.
    // -------------------------------------------------------------------------
    let seated_proj = h
        .seed_project(
            "Stored Seats",
            "price_growth_m",
            "Growth",
            Some("cus_2"),
            Some("sub_flat_2"),
            Some("sub_met_2"),
            Some("active"),
            Some("active"),
            Some(2),
            None,
        )
        .await?;
    let team_a = Uuid::new_v4();
    let team_b = Uuid::new_v4();
    for (tid, name) in [(team_a, "Team A"), (team_b, "Team B")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $1::text)"#,
        )
        .bind(tid)
        .bind(seated_proj)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    // Insert 4 distinct users into seated_proj, while stored seats = 2.
    for uid in [USER_ID, USER_2, USER_3, USER_4] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4::uuid, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seated_proj)
        .bind(team_a)
        .bind(uid)
        .execute(&pool)
        .await?;
    }
    let (status, _) = h
        .put(
            &format!("/api/project/{seated_proj}/change-plan"),
            Some(seated_proj),
            false,
            json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let call = stripe
        .state
        .lock()
        .calls
        .last()
        .cloned()
        .ok_or("missing change_plan call")?;
    assert_eq!(call.subscription_id, "sub_flat_2");
    assert_eq!(call.metered_subscription_id.as_deref(), Some("sub_met_2"));
    assert_eq!(call.plan_name, "Scale");
    assert_eq!(
        call.quantity, 2,
        "stored positive seats must win over member count"
    );
    assert!(!call.is_yearly);
    assert_eq!(call.end_trial_at, None);
    assert!(call.require_payment_method);
    let row = sqlx::query(
        r#"SELECT "paymentProviderSubscriptionSeats", "trialEndsAt" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(seated_proj)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<i32>, _>("paymentProviderSubscriptionSeats")?,
        Some(2)
    );
    assert_eq!(
        row.try_get::<Option<DateTime<Utc>>, _>("trialEndsAt")?,
        None,
        "a project with no trial must keep trialEndsAt NULL"
    );

    // Project with NULL stored seats falls back to distinct TeamMember count (3 unique across 4 rows).
    let unseated_proj = h
        .seed_project(
            "Fallback Seats",
            "price_growth_m",
            "Growth",
            Some("cus_3"),
            Some("sub_flat_3"),
            Some("sub_met_3"),
            Some("active"),
            Some("active"),
            None,
            None,
        )
        .await?;
    let team_c = Uuid::new_v4();
    let team_d = Uuid::new_v4();
    for (tid, name) in [(team_c, "Team C"), (team_d, "Team D")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $1::text)"#,
        )
        .bind(tid)
        .bind(unseated_proj)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    for (tid, uid) in [
        (team_c, USER_ID),
        (team_d, USER_ID), // duplicate user in second team -> counted once
        (team_c, USER_2),
        (team_d, USER_3),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4::uuid, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(unseated_proj)
        .bind(tid)
        .bind(uid)
        .execute(&pool)
        .await?;
    }
    let (status, _) = h
        .put(
            &format!("/api/project/{unseated_proj}/change-plan"),
            Some(unseated_proj),
            false,
            json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        stripe.state.lock().calls.last().map(|c| c.quantity),
        Some(3)
    );
    let stored_seats: Option<i32> = sqlx::query_scalar(
        r#"SELECT "paymentProviderSubscriptionSeats" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(unseated_proj)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_seats, Some(3));

    // -------------------------------------------------------------------------
    // 3. Lapsed project (`unpaid` + `canceled`): card plan change replaces subs,
    //    reads both statuses from Stripe, updates both columns, and resumes its
    //    set-aside probes (MonitorProbe, NetworkDevice, DataStore) + pending hints!
    // -------------------------------------------------------------------------
    let lapsed_proj = h
        .seed_project(
            "Lapsed Project",
            "price_growth_m",
            "Growth",
            Some("cus_lapsed"),
            Some("sub_old_flat"),
            Some("sub_old_met"),
            Some("unpaid"),
            Some("canceled"),
            Some(3),
            Some(Utc::now() + ChronoDuration::days(10)), // stale future trial to be closed
        )
        .await?;

    let probe_active = Uuid::new_v4();
    let probe_disabled = Uuid::new_v4();
    let probe_later = Uuid::new_v4();
    for (pid, name) in [
        (probe_active, "Probe Active"),
        (probe_disabled, "Probe Disabled"),
        (probe_later, "Probe Later"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe")
               VALUES ($1, 1, $2, $3, $1::text, $1::text, '1.0.0', false)"#,
        )
        .bind(pid)
        .bind(lapsed_proj)
        .bind(name)
        .execute(&pool)
        .await?;
    }

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(status_id)
    .bind(lapsed_proj)
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'API', 'api', 'API', $3)"#,
    )
    .bind(monitor_id)
    .bind(lapsed_proj)
    .bind(status_id)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let mp_due = Uuid::new_v4();
    let mp_disabled = Uuid::new_v4();
    let mp_later = Uuid::new_v4();
    for (mp_id, probe_id, enabled, next_ping) in [
        (
            mp_due,
            probe_active,
            true,
            now + ChronoDuration::minutes(12),
        ),
        (
            mp_disabled,
            probe_disabled,
            false,
            now + ChronoDuration::minutes(12),
        ),
        (
            mp_later,
            probe_later,
            true,
            now + ChronoDuration::minutes(60),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(mp_id)
        .bind(lapsed_proj)
        .bind(probe_id)
        .bind(monitor_id)
        .bind(enabled)
        .bind(next_ping)
        .execute(&pool)
        .await?;
    }

    let device_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "probeId", "nextPollAt")
           VALUES ($1, 1, $2, 'Core Switch', 'core-switch', '10.0.0.1', $3, $4)"#,
    )
    .bind(device_id)
    .bind(lapsed_proj)
    .bind(probe_active)
    .bind(now + ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;

    let store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "scanProbeId", "nextContentScanAt", "nextTableHealthCollectionAt")
           VALUES ($1, 1, $2, 'Prod DB', 'pg:prod', 'PostgreSQL', $3, $4, $5)"#,
    )
    .bind(store_id)
    .bind(lapsed_proj)
    .bind(probe_active)
    .bind(now + ChronoDuration::minutes(8))
    .bind(now + ChronoDuration::minutes(90)) // outside 21-min window -> preserved!
    .execute(&pool)
    .await?;

    // Configure Stripe to replace both subscriptions and report both as active, with no trial.
    {
        let mut st = stripe.state.lock();
        st.next_subscription_id = Some("sub_new_flat".to_string());
        st.next_metered_subscription_id = Some("sub_new_met".to_string());
        st.next_trial_ends_at = None;
    }
    stripe.set_status("sub_new_flat", SubscriptionStatus::Active);
    stripe.set_status("sub_new_met", SubscriptionStatus::Active);

    // Caller passes explicit `endTrialAt: null` -> stale future trial must be closed now!
    let (status, body) = h
        .put(
            &format!("/api/project/{lapsed_proj}/admin-change-plan"),
            None,
            true,
            json!({ "data": { "paymentProviderPlanId": "price_scale_y", "endTrialAt": null } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "unexpected reply: {body}");

    let proj_row = sqlx::query(
        r#"SELECT "paymentProviderPlanId", "planName",
                  "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
                  "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
                  "trialEndsAt"
           FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(lapsed_proj)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        proj_row
            .try_get::<Option<String>, _>("paymentProviderPlanId")?
            .as_deref(),
        Some("price_scale_y")
    );
    assert_eq!(
        proj_row
            .try_get::<Option<String>, _>("planName")?
            .as_deref(),
        Some("Scale")
    );
    assert_eq!(
        proj_row
            .try_get::<Option<String>, _>("paymentProviderSubscriptionId")?
            .as_deref(),
        Some("sub_new_flat")
    );
    assert_eq!(
        proj_row
            .try_get::<Option<String>, _>("paymentProviderMeteredSubscriptionId")?
            .as_deref(),
        Some("sub_new_met")
    );
    assert_eq!(
        proj_row
            .try_get::<Option<String>, _>("paymentProviderSubscriptionStatus")?
            .as_deref(),
        Some("active")
    );
    assert_eq!(
        proj_row
            .try_get::<Option<String>, _>("paymentProviderMeteredSubscriptionStatus")?
            .as_deref(),
        Some("active")
    );
    let closed_trial = proj_row
        .try_get::<Option<DateTime<Utc>>, _>("trialEndsAt")?
        .ok_or("expected closed trial timestamp")?;
    assert!(
        closed_trial <= Utc::now() + ChronoDuration::seconds(5),
        "stale future trial should have been closed now, got {closed_trial}"
    );

    // Verify ProbesServedAgain updated due-within-window rows and left disabled/later ones alone.
    let after = Utc::now() + ChronoDuration::seconds(2);
    let due_ping: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(mp_due)
            .fetch_one(&pool)
            .await?;
    assert!(
        due_ping <= after,
        "set-aside enabled MonitorProbe must be due now: {due_ping}"
    );

    let disabled_ping: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(mp_disabled)
            .fetch_one(&pool)
            .await?;
    assert!(
        disabled_ping > now + ChronoDuration::minutes(10),
        "disabled MonitorProbe must not be made due"
    );

    let later_ping: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(mp_later)
            .fetch_one(&pool)
            .await?;
    assert!(
        later_ping > now + ChronoDuration::minutes(50),
        "later-scheduled MonitorProbe (>21m) must keep its schedule"
    );

    let device_poll: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPollAt" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(device_id)
            .fetch_one(&pool)
            .await?;
    assert!(device_poll <= after, "NetworkDevice must be made due now");

    let store_row = sqlx::query(
        r#"SELECT "nextContentScanAt", "nextTableHealthCollectionAt" FROM "DataStore" WHERE "_id" = $1"#,
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await?;
    let content_scan: DateTime<Utc> = store_row.try_get("nextContentScanAt")?;
    let health_coll: DateTime<Utc> = store_row.try_get("nextTableHealthCollectionAt")?;
    assert!(
        content_scan <= after,
        "set-aside DataStore content scan must be due now"
    );
    assert!(
        health_coll > now + ChronoDuration::minutes(80),
        "DataStore column scheduled >21m ahead must keep its time"
    );

    // Probe pending-work hints written for probe_active, not for probe_disabled / probe_later.
    let raw_hint = h
        .cache
        .get(&probe_pending_work::key_for(&probe_active.to_string()))
        .await?
        .ok_or("expected pending-work hint for probe_active")?;
    let hint = ProbePendingWork::from_json_str(&raw_hint).ok_or("invalid hint json")?;
    assert_eq!(
        hint.flags.get(probe_pending_work::feature::MONITORS),
        Some(&true)
    );
    assert_eq!(
        hint.flags.get(probe_pending_work::feature::NETWORK_DEVICES),
        Some(&true)
    );
    assert_eq!(
        hint.flags.get(probe_pending_work::feature::DATA_SECURITY),
        Some(&true)
    );
    assert_eq!(
        hint.flags
            .get(probe_pending_work::feature::DATA_OBSERVABILITY),
        Some(&true)
    );
    assert!(h
        .cache
        .get(&probe_pending_work::key_for(&probe_disabled.to_string()))
        .await?
        .is_none());
    assert!(h
        .cache
        .get(&probe_pending_work::key_for(&probe_later.to_string()))
        .await?
        .is_none());

    // -------------------------------------------------------------------------
    // 4. Unread subscription status leaves that column untouched; provider trial
    //    date wins over existing trial; moving an already-served project does
    //    NOT touch its probes.
    // -------------------------------------------------------------------------
    let provider_trial = Utc::now() + ChronoDuration::days(21);
    {
        let mut st = stripe.state.lock();
        st.next_subscription_id = Some("sub_flat_4".to_string());
        st.next_metered_subscription_id = Some("sub_met_4".to_string());
        st.next_trial_ends_at = Some(provider_trial);
    }
    stripe.set_status("sub_flat_4", SubscriptionStatus::Trialing);
    stripe.fail_status("sub_met_4", "transient Stripe error");

    let future_ping = Utc::now() + ChronoDuration::minutes(15);
    sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = $2 WHERE "_id" = $1"#)
        .bind(mp_due)
        .bind(future_ping)
        .execute(&pool)
        .await?;

    let (status, body) = h
        .put(
            &format!("/api/project/{lapsed_proj}/admin-change-plan"),
            None,
            true,
            json!({ "data": { "paymentProviderPlanId": "price_ent_m" } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "unexpected reply: {body}");

    let proj_row2 = sqlx::query(
        r#"SELECT "paymentProviderSubscriptionStatus",
                  "paymentProviderMeteredSubscriptionStatus",
                  "trialEndsAt"
           FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(lapsed_proj)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        proj_row2
            .try_get::<Option<String>, _>("paymentProviderSubscriptionStatus")?
            .as_deref(),
        Some("trialing")
    );
    assert_eq!(
        proj_row2
            .try_get::<Option<String>, _>("paymentProviderMeteredSubscriptionStatus")?
            .as_deref(),
        Some("active"),
        "unread metered status must leave previous value intact"
    );
    let saved_trial = proj_row2
        .try_get::<Option<DateTime<Utc>>, _>("trialEndsAt")?
        .ok_or("expected provider trial end")?;
    assert!((saved_trial - provider_trial).num_seconds().abs() <= 1);

    let untouched_ping: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(mp_due)
            .fetch_one(&pool)
            .await?;
    assert!(
        (untouched_ping - future_ping).num_seconds().abs() <= 1,
        "already-served project must not have its probes moved"
    );

    Ok(())
}

#[tokio::test]
async fn extend_trial_enforces_metered_sub_exact_timestamp_cache_invalidation_and_probe_resume(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin")
           VALUES ($1::uuid, 1, 'Master Admin', 'master-trial@acme.test', $1, true)"#,
    )
    .bind(USER_ID)
    .execute(&pool)
    .await?;

    let session_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
           VALUES ($1::uuid, 1, $2::uuid, $1, now() + interval '1 day', false)"#,
    )
    .bind(&session_id)
    .bind(USER_ID)
    .execute(&pool)
    .await?;

    let stripe = FakeStripe::new(false);
    stripe.set_status("sub_flat_ext", SubscriptionStatus::Trialing);
    stripe.set_status("sub_met_ext", SubscriptionStatus::Trialing);

    let cache = Arc::new(LocalCacheBackend::new(64));
    let resolver = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(JWT_SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: true,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        JWT_SECRET.to_string(),
    ));
    let master_token = sign_session_token(
        JWT_SECRET,
        &SessionTokenFields {
            user_id: USER_ID.to_string(),
            email: "master-trial@acme.test".to_string(),
            name: "Master Admin".to_string(),
            timezone: None,
            is_master_admin: true,
            is_global_login: true,
            session_id,
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        Utc::now().timestamp() - 1,
        900,
    );

    let cfg = CoreDomainConfig {
        billing_enabled: true,
        ..CoreDomainConfig::default()
    };
    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let mut state = CoreDomainState::with_in_memory_providers(
        cfg,
        Arc::clone(&resolver) as Arc<dyn AuthResolver>,
        store,
    );
    state.subscription_plans = test_plans();
    state.billing_provider = Some(Arc::clone(&stripe) as Arc<dyn BillingProvider>);
    state.cache = Some(Arc::clone(&cache) as Arc<dyn CacheBackend>);
    let router = build_router(Arc::new(state));

    let send_extend = |proj: Uuid, body: Value| {
        let router = router.clone();
        let token = master_token.clone();
        async move {
            let req = Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/project/{proj}/extend-trial"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))?;
            let resp = router.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<_, Box<dyn std::error::Error>>((status, json))
        }
    };

    // 1. Missing metered subscription must refuse with NO_USAGE_SUBSCRIPTION_MESSAGE (#16134).
    let no_metered_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "paymentProviderPlanId", "planName",
               "paymentProviderCustomerId", "paymentProviderSubscriptionId",
               "paymentProviderMeteredSubscriptionId", "paymentProviderSubscriptionStatus",
               "paymentProviderMeteredSubscriptionStatus"
           ) VALUES ($1, 1, 'NoMetered', $2, 'price_growth_m', 'Growth', 'cus_1', 'sub_flat_only', NULL, 'unpaid', NULL)"#,
    )
    .bind(no_metered_proj)
    .bind(format!("no-metered-{no_metered_proj}"))
    .execute(&pool)
    .await?;

    let exact_target = Utc::now() + ChronoDuration::hours(36) + ChronoDuration::minutes(17);
    let exact_target_secs =
        DateTime::<Utc>::from_timestamp(exact_target.timestamp(), 0).ok_or("valid timestamp")?;

    let (status, body) = send_extend(
        no_metered_proj,
        json!({ "data": { "trialEndsAt": exact_target_secs.to_rfc3339() } }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "reply: {body}");
    assert_eq!(body["message"], NO_USAGE_SUBSCRIPTION_MESSAGE);
    assert!(stripe.state.lock().extend_trial_calls.is_empty());

    // 2. Unpaid project with cached unpaid state and a paused MonitorProbe.
    let unpaid_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "paymentProviderPlanId", "planName",
               "paymentProviderCustomerId", "paymentProviderSubscriptionId",
               "paymentProviderMeteredSubscriptionId", "paymentProviderSubscriptionStatus",
               "paymentProviderMeteredSubscriptionStatus", "isBlocked"
           ) VALUES ($1, 1, 'UnpaidTrial', $2, 'price_growth_m', 'Growth', 'cus_1', 'sub_flat_ext', 'sub_met_ext', 'unpaid', 'unpaid', false)"#,
    )
    .bind(unpaid_proj)
    .bind(format!("unpaid-trial-{unpaid_proj}"))
    .execute(&pool)
    .await?;

    // Warm PgAuthResolver's project-state cache so the project is cached as unpaid.
    let cached_before = resolver
        .get_project(&unpaid_proj.to_string())
        .await?
        .ok_or("expected project state")?;
    assert!(
        cached_before.is_subscription_unpaid,
        "precondition: project must be cached as unpaid before extend_trial"
    );

    // Seed an enabled MonitorProbe set aside 10 minutes in the future.
    let status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let mp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', 1)"#,
    )
    .bind(status_id)
    .bind(unpaid_proj)
    .bind(format!("op-{status_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'M', $3, 'Website', $4)"#,
    )
    .bind(monitor_id)
    .bind(unpaid_proj)
    .bind(format!("m-{monitor_id}"))
    .bind(status_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe", "projectId")
           VALUES ($1, 1, $2, 'P', $3, '1.0.0', false, $4)"#,
    )
    .bind(probe_id)
    .bind(format!("k-{probe_id}"))
    .bind(format!("p-{probe_id}"))
    .bind(unpaid_proj)
    .execute(&pool)
    .await?;
    let set_aside_at = Utc::now() + ChronoDuration::minutes(10);
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled", "nextPingAt")
           VALUES ($1, 1, $2, $3, $4, true, $5)"#,
    )
    .bind(mp_id)
    .bind(unpaid_proj)
    .bind(monitor_id)
    .bind(probe_id)
    .bind(set_aside_at)
    .execute(&pool)
    .await?;

    // Extend the trial to an exact non-midnight timestamp.
    let (status, body) = send_extend(
        unpaid_proj,
        json!({ "data": { "trialEndsAt": exact_target_secs.to_rfc3339() } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "unexpected reply: {body}");

    // Provider received exact timestamp (no day rounding) with both flat and metered sub IDs.
    {
        let calls = &stripe.state.lock().extend_trial_calls;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].subscription_id, "sub_flat_ext");
        assert_eq!(
            calls[0].metered_subscription_id.as_deref(),
            Some("sub_met_ext")
        );
        assert_eq!(calls[0].trial_ends_at, exact_target_secs);
    }

    // DB stores exact timestamp and trialing statuses.
    let row = sqlx::query(
        r#"SELECT "trialEndsAt", "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus"
           FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(unpaid_proj)
    .fetch_one(&pool)
    .await?;
    let stored_end: DateTime<Utc> = row
        .try_get::<Option<DateTime<Utc>>, _>("trialEndsAt")?
        .ok_or("expected trialEndsAt")?;
    assert_eq!(stored_end, exact_target_secs);
    assert_eq!(
        row.try_get::<Option<String>, _>("paymentProviderSubscriptionStatus")?
            .as_deref(),
        Some("trialing")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("paymentProviderMeteredSubscriptionStatus")?
            .as_deref(),
        Some("trialing")
    );

    // Cached unpaid plan was invalidated immediately (no stale 402!).
    let cached_after = resolver
        .get_project(&unpaid_proj.to_string())
        .await?
        .ok_or("expected project state")?;
    assert!(
        !cached_after.is_subscription_unpaid,
        "extend_trial must invalidate cached unpaid state immediately"
    );

    // Paused MonitorProbe was resumed immediately and probe pending-work hint written.
    let after_ping: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(mp_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        after_ping <= Utc::now() + ChronoDuration::seconds(2),
        "paused probe must be made due immediately after extend_trial: {after_ping}"
    );
    let hint_raw = cache
        .get(&probe_pending_work::key_for(&probe_id.to_string()))
        .await?
        .ok_or("expected probe pending-work hint after extend_trial")?;
    let hint: ProbePendingWork = serde_json::from_str(&hint_raw)?;
    assert_eq!(
        hint.flags.get(probe_pending_work::feature::MONITORS),
        Some(&true)
    );

    Ok(())
}

/// Regression test for #16530 (`R3-T1-05`): `PUT /api/project/:id/change-plan` must NEVER accept
/// a client-supplied `endTrialAt` (preventing arbitrary free trial extensions by project owners),
/// while master-admin `extend-trial` continues to work.
#[tokio::test]
async fn change_plan_ignores_client_supplied_end_trial_at_for_non_master_admin() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let stripe = FakeStripe::new(true);
    let h = Harness::new(pool.clone(), Arc::clone(&stripe)).await?;

    let proj = h
        .seed_project(
            "Trial Fraud Guard",
            "price_growth_m",
            "Growth",
            Some("cus_guard"),
            Some("sub_flat_guard"),
            Some("sub_met_guard"),
            Some("active"),
            Some("active"),
            Some(2),
            None,
        )
        .await?;

    let (status, body) = h
        .put(
            &format!("/api/project/{proj}/change-plan"),
            Some(proj),
            false,
            json!({
                "data": {
                    "paymentProviderPlanId": "price_scale_m",
                    "endTrialAt": "2030-01-01T00:00:00Z"
                }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "unexpected reply: {body}");

    let call = stripe
        .state
        .lock()
        .calls
        .last()
        .cloned()
        .ok_or("expected change_plan_full call")?;
    assert_eq!(
        call.end_trial_at, None,
        "non-master-admin change-plan must not forward client endTrialAt to Stripe"
    );

    let trial_ends_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "trialEndsAt" FROM "Project" WHERE "_id" = $1"#)
            .bind(proj)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        trial_ends_at, None,
        "client-supplied endTrialAt must not be persisted on Project"
    );

    Ok(())
}

/// Regression test for #16534 (`R3-T1-09`): `POST /api/api-key/:id/reset-key` runs through
/// `PgService` billing (`PlanType::Growth`), unpaid-subscription lockout, Read-for-Write RBAC,
/// actor attribution, Enterprise audit logging, and immediately invalidates `PgAuthResolver`'s
/// cached API key entry so the rotated key stops authenticating at once (0ms stale window).
#[tokio::test]
async fn reset_api_key_enforces_pg_service_gates_audit_and_immediate_cache_invalidation(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache = Arc::new(LocalCacheBackend::new(256));
    let encryption_secret = "reset-api-key-enc-secret";

    let owner_id = Uuid::new_v4();
    let edit_only_id = Uuid::new_v4();
    for (uid, email) in [
        (owner_id, "owner-apikey@acme.test"),
        (edit_only_id, "edit-only@acme.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, 'User', $2, $1::text)"#,
        )
        .bind(uid)
        .bind(email)
        .execute(&pool)
        .await?;
    }

    let free_project = Uuid::new_v4();
    let unpaid_project = Uuid::new_v4();
    let growth_project = Uuid::new_v4();
    for (pid, name, plan_id, plan_name, sub_status) in [
        (free_project, "FreeProj", "price_free_m", "Free", "active"),
        (
            unpaid_project,
            "UnpaidProj",
            "price_growth_m",
            "Growth",
            "unpaid",
        ),
        (
            growth_project,
            "GrowthProj",
            "price_growth_m",
            "Growth",
            "active",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId",
                   "planName", "paymentProviderSubscriptionStatus", "isBlocked")
               VALUES ($1, 1, $2, $1::text, $3, $4, $5, false)"#,
        )
        .bind(pid)
        .bind(name)
        .bind(plan_id)
        .bind(plan_name)
        .bind(sub_status)
        .execute(&pool)
        .await?;
    }

    // Seed an API key on each project; for growth_project keep the raw UUID so we can resolve it.
    let old_raw_uuid = Uuid::new_v4();
    let old_raw = old_raw_uuid.hyphenated().to_string();
    let old_hash = ou_domain_core::api_key_hash(&old_raw, encryption_secret);
    let old_hint = old_raw[old_raw.len() - 4..].to_string();
    let free_key_id = Uuid::new_v4();
    let unpaid_key_id = Uuid::new_v4();
    let growth_key_id = Uuid::new_v4();
    for (kid, pid, hash, hint) in [
        (
            free_key_id,
            free_project,
            old_hash.as_str(),
            old_hint.as_str(),
        ),
        (
            unpaid_key_id,
            unpaid_project,
            old_hash.as_str(),
            old_hint.as_str(),
        ),
        (
            growth_key_id,
            growth_project,
            old_hash.as_str(),
            old_hint.as_str(),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey",
                   "apiKeyHint", "expiresAt", "isEnabled")
               VALUES ($1, 1, $2, 'Deploy Key', $1::text, $3, $4, now() + interval '30 days', true)"#,
        )
        .bind(kid)
        .bind(pid)
        .bind(hash)
        .bind(hint)
        .execute(&pool)
        .await?;
    }

    // Wire a live PgAuthResolver backed by the same shared cache to verify immediate revocation.
    let pg_auth = Arc::new(
        PgAuthResolver::with_signing_key(
            pool.clone(),
            PgAuthSettings {
                encryption_secret: Some(encryption_secret.to_string()),
                previous_encryption_secret: None,
                billing_enabled: true,
                subscription_plans: vec![
                    ou_base_api::SubscriptionPlan {
                        name: "Free".to_string(),
                        monthly_plan_id: "price_free_m".to_string(),
                        yearly_plan_id: "price_free_y".to_string(),
                    },
                    ou_base_api::SubscriptionPlan {
                        name: "Growth".to_string(),
                        monthly_plan_id: "price_growth_m".to_string(),
                        yearly_plan_id: "price_growth_y".to_string(),
                    },
                ],
                mcp_oauth_enabled: false,
                enterprise_edition: false,
            },
            JWT_SECRET.to_string(),
        )
        .with_shared_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>),
    );

    // Warm PgAuthResolver's API key cache with the OLD growth API key BEFORE reset.
    // Delete the duplicate hashes on free/unpaid first only after lookup? No — make unique hashes!
    let free_raw = Uuid::new_v4().hyphenated().to_string();
    let unpaid_raw = Uuid::new_v4().hyphenated().to_string();
    sqlx::query(r#"UPDATE "ApiKey" SET "apiKey" = $2 WHERE "_id" = $1"#)
        .bind(free_key_id)
        .bind(ou_domain_core::api_key_hash(&free_raw, encryption_secret))
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "ApiKey" SET "apiKey" = $2 WHERE "_id" = $1"#)
        .bind(unpaid_key_id)
        .bind(ou_domain_core::api_key_hash(&unpaid_raw, encryption_secret))
        .execute(&pool)
        .await?;

    let resolved_before = pg_auth.resolve_api_key(old_raw_uuid).await?;
    assert!(
        resolved_before.is_some(),
        "precondition: old key must resolve and enter PgAuthResolver's 60s cache"
    );

    // Build CoreDomainState with PgService (ApiKeyHooks + RecordingAuditEmitter + billing_enabled).
    let auth = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    for (pid, plan, unpaid) in [
        (free_project, PlanType::Free, false),
        (unpaid_project, PlanType::Growth, true),
        (growth_project, PlanType::Growth, false),
    ] {
        auth.add_project(ProjectAuthState {
            project_id: pid.to_string(),
            current_plan: Some(plan),
            is_subscription_unpaid: unpaid,
            is_blocked: false,
            requires_sso: false,
        });
        auth.set_user_tenant_permissions(
            owner_id.to_string(),
            pid.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    // Caller with EditProjectApiKey ONLY (no ReadProjectApiKey -> Read-for-Write must refuse!).
    auth.set_user_tenant_permissions(
        edit_only_id.to_string(),
        growth_project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("EditProjectApiKey")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owner_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let edit_only_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: edit_only_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    let audit = Arc::new(RecordingAuditEmitter::default());
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        "ApiKey",
        Arc::new(ApiKeyHooks::new(Some(
            Arc::clone(&cache) as Arc<dyn HookCache>
        ))),
    )?;
    let records = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            rbac: RbacEngine::new().with_billing_enabled(true),
            audit_emitter: Some(Arc::clone(&audit) as Arc<dyn ou_db_pg::AuditEmitter>),
            encryption_secret: encryption_secret.to_string(),
            ..PgServiceConfig::default()
        },
    ));

    let cfg = CoreDomainConfig {
        billing_enabled: true,
        encryption_secret: encryption_secret.to_string(),
        ..CoreDomainConfig::default()
    };
    let mut state = CoreDomainState::with_in_memory_providers(
        cfg,
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::new(PgCoreStore::new(pool.clone())),
    );
    state.records = Some(records);
    state.cache = Some(Arc::clone(&cache) as Arc<dyn CacheBackend>);
    let router = build_router(Arc::new(state));

    let post_reset = |key_id: Uuid, proj_id: Uuid, tok: &str| {
        let router = router.clone();
        let tok = tok.to_string();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("/api/api-key/{key_id}/reset-key"))
                .header("authorization", format!("Bearer {tok}"))
                .header(HEADER_PROJECT_ID, proj_id.to_string())
                .body(Body::empty())?;
            let resp = router.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<_, Box<dyn std::error::Error>>((status, json))
        }
    };

    // 1. Free plan refused by TableBillingAccessControl (PlanType::Growth required).
    let (st, body) = post_reset(free_key_id, free_project, &owner_token).await?;
    assert!(
        matches!(
            st,
            StatusCode::PAYMENT_REQUIRED
                | StatusCode::BAD_REQUEST
                | StatusCode::UNPROCESSABLE_ENTITY
        ),
        "Free plan must not reset API keys; got {st}: {body}"
    );

    // 2. Unpaid Growth project refused with 402 PaymentRequired.
    let (st, body) = post_reset(unpaid_key_id, unpaid_project, &owner_token).await?;
    assert_eq!(
        st,
        StatusCode::PAYMENT_REQUIRED,
        "Unpaid project must get 402; got {st}: {body}"
    );

    // 3. EditProjectApiKey without ReadProjectApiKey refused by Read-for-Write.
    let (st, body) = post_reset(growth_key_id, growth_project, &edit_only_token).await?;
    assert_eq!(
        st,
        StatusCode::UNPROCESSABLE_ENTITY,
        "Caller lacking ReadProjectApiKey must be refused; got {st}: {body}"
    );

    // 4. Growth ProjectOwner succeeds, stamps lastModifiedBy*, writes AuditLog, and IMMEDIATELY
    //    evicts the old key from PgAuthResolver's cache!
    let (st, body) = post_reset(growth_key_id, growth_project, &owner_token).await?;
    assert_eq!(st, StatusCode::OK, "unexpected reply: {body}");
    let new_raw = body["apiKey"]
        .as_str()
        .ok_or("missing apiKey in reset reply")?;
    let new_raw_uuid = Uuid::parse_str(new_raw)?;
    assert_ne!(new_raw_uuid, old_raw_uuid);

    let row = sqlx::query(
        r#"SELECT "lastModifiedByUserId"::text, "lastModifiedByActorType"
           FROM "ApiKey" WHERE "_id" = $1"#,
    )
    .bind(growth_key_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("lastModifiedByUserId")?
            .as_deref(),
        Some(owner_id.to_string().as_str())
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("lastModifiedByActorType")?
            .as_deref(),
        Some("User")
    );

    assert!(
        audit
            .updates()
            .iter()
            .any(|update| update.event.table_name == "ApiKey"
                && update.event.record_id == growth_key_id.to_string()
                && update.event.user_id.as_deref() == Some(owner_id.to_string().as_str())),
        "expected AuditLog update event for reset API key"
    );

    // 0ms after reset: old key MUST stop authenticating immediately; new key MUST authenticate!
    assert!(
        pg_auth.resolve_api_key(old_raw_uuid).await?.is_none(),
        "rotated old API key must stop authenticating immediately without waiting 60s"
    );
    assert!(
        pg_auth.resolve_api_key(new_raw_uuid).await?.is_some(),
        "newly rotated API key must authenticate immediately"
    );

    Ok(())
}

/// Regression test for #16542 (`R3-T1-17`): regenerating two-factor backup codes must delete ALL
/// prior `UserTwoFactorBackupCode` rows including spent (`usedAt IS NOT NULL`) ones, while
/// ordinary non-regeneration user updates keep spent rows intact.
#[tokio::test]
async fn backup_code_regeneration_deletes_spent_rows_and_resets_total_count() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgCoreStore::new(pool.clone());

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Backup User', 'backup-user@acme.test', $1::text)"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;

    // Seed 10 backup codes, then mark 3 of them spent (`usedAt = now()`).
    let mut user = store
        .get_user(&user_id.to_string())
        .await?
        .ok_or("user missing")?;
    let initial_hashes: Vec<String> = (0..10).map(|i| format!("initial-hash-{i:02}")).collect();
    user.backup_code_hashes = initial_hashes.clone();
    user.backup_codes_total_count = 10;
    store.upsert_user(user).await?;

    for hash in initial_hashes.iter().take(3) {
        sqlx::query(
            r#"UPDATE "UserTwoFactorBackupCode" SET "usedAt" = now()
               WHERE "userId" = $1 AND "codeHash" = $2"#,
        )
        .bind(user_id)
        .bind(hash)
        .execute(&pool)
        .await?;
    }

    let loaded = store
        .get_user(&user_id.to_string())
        .await?
        .ok_or("user missing")?;
    assert_eq!(loaded.backup_codes_total_count, 10);
    assert_eq!(loaded.backup_code_hashes.len(), 7);

    // Ordinary profile update must preserve the 3 spent rows (total=10, unused=7).
    let mut renamed = loaded.clone();
    renamed.name = "Renamed Backup User".to_string();
    store.upsert_user(renamed).await?;
    let after_rename = store
        .get_user(&user_id.to_string())
        .await?
        .ok_or("user missing")?;
    assert_eq!(after_rename.backup_codes_total_count, 10);
    assert_eq!(after_rename.backup_code_hashes.len(), 7);

    // Regenerate 10 brand-new backup codes: ALL prior rows (including the 3 spent rows) must go!
    let mut regenerated = after_rename;
    regenerated.backup_code_hashes = (0..10).map(|i| format!("regen-hash-{i:02}")).collect();
    regenerated.backup_codes_total_count = 10;
    store.upsert_user(regenerated).await?;

    let row_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "UserTwoFactorBackupCode" WHERE "userId" = $1"#)
            .bind(user_id)
            .fetch_one(&pool)
            .await?;
    let spent_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserTwoFactorBackupCode" WHERE "userId" = $1 AND "usedAt" IS NOT NULL"#,
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row_count, 10,
        "stale spent rows must be deleted on regenerate"
    );
    assert_eq!(
        spent_count, 0,
        "no spent backup codes may remain after regenerate"
    );

    let after_regen = store
        .get_user(&user_id.to_string())
        .await?
        .ok_or("user missing")?;
    assert_eq!(after_regen.backup_codes_total_count, 10);
    assert_eq!(after_regen.backup_code_hashes.len(), 10);

    Ok(())
}
