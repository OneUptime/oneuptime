//! PostgreSQL + Valkey pay-as-you-go billing admission (`billing_admission.rs`).
//!
//! Implements [`PayAsYouGo`] (and builds [`ProjectAdmission`]) matching Node's
//! `PayAsYouGoBillingService.canUsePayAsYouGo` / `requirePayAsYouGo`:
//! - When `billing_enabled` is `false`, immediately admits every project.
//! - When `billing_enabled` is `true`, checks (with in-process 60s positive /
//!   10s denial TTL cache and optional shared Valkey verdict cache under
//!   Node's `billing-admission` namespace):
//!   1. Verified reseller agreement (`Project.resellerId` + `resellerPlanId` +
//!      used `PromoCode` row for `(projectId, resellerId)`).
//!   2. Cloud marketplace purchase (`Project.billingMarketplace` set -> requires
//!      active `paymentProviderSubscriptionStatus`: `active` | `trialing` | `past_due`).
//!   3. Paid subscription plan (`Project.paymentProviderPlanId` resolved in
//!      `SubscriptionPlans`, where `plan.name() != "Free"`).
//!   4. Free plan with payment method on file (`Project.paymentProviderCustomerId`
//!      present AND either fresh kept `paymentProviderHasPaymentMethod` within
//!      24h/1h OR live provider check via `BillingService`, persisted back to
//!      `Project` with optimistic CAS).
//! - Refuses unauthorized projects with [`IngestionKeyError::PaymentRequired`]
//!   carrying [`PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE`].

use crate::ingestion_keys::{
    IngestionKeyError, PayAsYouGo, ProjectAdmission, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
};
use crate::ttl_cache::{CacheClock, SystemClock, TtlCache};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_billing::{BillingService, SubscriptionPlans, SubscriptionStatus};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError};
use ou_db_pg::trial_features::TrialFeatureGate;
use ou_db_pg::DbError;
use parking_lot::Mutex;
use sqlx::{PgPool, Row};
use std::fmt;
use std::sync::{Arc, Weak};
use std::time::Duration;
use uuid::Uuid;

/// Shared Valkey namespace matching Node's `SHARED_VERDICT_NAMESPACE`.
pub const BILLING_ADMISSION_NAMESPACE: &str = "billing-admission";
/// Positive in-process cache TTL (`AUTHORIZATION_CACHE_TTL_IN_MS`).
pub const AUTHORIZATION_CACHE_TTL: Duration = Duration::from_secs(60);
/// Negative in-process cache TTL (`DENIAL_CACHE_TTL_IN_MS`).
pub const DENIAL_CACHE_TTL: Duration = Duration::from_secs(10);
/// Shared Valkey approval TTL (`SHARED_APPROVAL_TTL_IN_SECONDS`).
pub const SHARED_APPROVAL_TTL: Duration = Duration::from_secs(10 * 60);
/// Shared Valkey denial TTL (`SHARED_DENIAL_TTL_IN_SECONDS`).
pub const SHARED_DENIAL_TTL: Duration = Duration::from_secs(60);
/// Shared generation TTL (`SHARED_GENERATION_TTL_IN_SECONDS`).
pub const SHARED_GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Max age of a kept `hasPaymentMethod = true` stamp (`KEPT_PAYMENT_METHOD_MAX_AGE_IN_MS`).
pub const KEPT_PAYMENT_METHOD_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Max age of a kept `hasPaymentMethod = false` stamp (`KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS`).
pub const KEPT_NO_PAYMENT_METHOD_MAX_AGE: Duration = Duration::from_secs(60 * 60);

const MAX_CACHED_PROJECTS: usize = 10_000;
const NOT_AUTHORIZED: &str = "none";

const FIND_BILLING_SETUP_SQL: &str = r#"
SELECT
    "paymentProviderPlanId" AS plan_id,
    "paymentProviderCustomerId" AS customer_id,
    "paymentProviderSubscriptionStatus" AS subscription_status,
    "paymentProviderHasPaymentMethod" AS has_payment_method,
    "paymentProviderPaymentMethodReadAt" AS payment_method_read_at,
    "billingMarketplace" AS billing_marketplace,
    "resellerId" AS reseller_id,
    "resellerPlanId" AS reseller_plan_id
FROM "Project"
WHERE "_id" = $1 AND "deletedAt" IS NULL
LIMIT 1
"#;

const FIND_REDEEMED_RESELLER_PROMO_SQL: &str = r#"
SELECT "_id"
FROM "PromoCode"
WHERE "projectId" = $1
  AND "resellerId" = $2
  AND "isPromoCodeUsed" = true
  AND "deletedAt" IS NULL
LIMIT 1
"#;

const CAS_PAYMENT_METHOD_NULL_SQL: &str = r#"
UPDATE "Project"
SET "paymentProviderHasPaymentMethod" = $2,
    "paymentProviderPaymentMethodReadAt" = $3
WHERE "_id" = $1
  AND "paymentProviderPaymentMethodReadAt" IS NULL
"#;

const CAS_PAYMENT_METHOD_EQ_SQL: &str = r#"
UPDATE "Project"
SET "paymentProviderHasPaymentMethod" = $2,
    "paymentProviderPaymentMethodReadAt" = $3
WHERE "_id" = $1
  AND "paymentProviderPaymentMethodReadAt" = $4
"#;

/// Why a project is authorized to incur usage charges (`PaymentAuthorization`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaymentAuthorization {
    /// Free plan with a payment method on file.
    PaymentMethod,
    /// Paid subscription plan (Growth / Scale / Enterprise).
    PaidPlan,
    /// Redeemed reseller license agreement.
    Reseller,
    /// Active cloud marketplace order.
    Marketplace,
}

impl PaymentAuthorization {
    const fn as_verdict_str(self) -> &'static str {
        match self {
            Self::PaymentMethod => "payment-method",
            Self::PaidPlan => "paid-plan",
            Self::Reseller => "reseller",
            Self::Marketplace => "marketplace",
        }
    }

    fn from_verdict_str(s: &str) -> Option<Option<Self>> {
        match s {
            "payment-method" => Some(Some(Self::PaymentMethod)),
            "paid-plan" => Some(Some(Self::PaidPlan)),
            "reseller" => Some(Some(Self::Reseller)),
            "marketplace" => Some(Some(Self::Marketplace)),
            NOT_AUTHORIZED => Some(None),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct ProjectBillingSetup {
    plan_id: Option<String>,
    customer_id: Option<String>,
    subscription_status: Option<String>,
    has_payment_method: Option<bool>,
    payment_method_read_at: Option<DateTime<Utc>>,
    billing_marketplace: Option<String>,
    reseller_id: Option<Uuid>,
    reseller_plan_id: Option<Uuid>,
}

/// Builds Node's `GlobalCache` key for a project's shared billing verdict.
pub fn shared_verdict_key(project_id: &str) -> String {
    format!("{BILLING_ADMISSION_NAMESPACE}-{project_id}")
}

/// Builds Node's `GlobalCache` key for a project's shared billing generation.
pub fn shared_generation_key(project_id: &str) -> String {
    format!("{BILLING_ADMISSION_NAMESPACE}-{project_id}-generation")
}

/// What a gate remembers of the projects it was asked about.
struct RememberedVerdicts {
    verdicts: TtlCache<Option<PaymentAuthorization>>,
    /// How often a project was forgotten: an answer worked out meanwhile may be from before, and
    /// is not kept.
    forgotten: u64,
}

/// The gates of this process, of which each surface that takes in telemetry has its own, so that
/// what changes a project's billing here reaches every one (Node had one for the process). One
/// that is dropped is left out the next time.
static GATES_OF_THIS_PROCESS: Mutex<Vec<Weak<Mutex<RememberedVerdicts>>>> =
    parking_lot::const_mutex(Vec::new());

/// A project's card, plan, purchase or subscription has changed
/// (`PayAsYouGoBillingService.invalidate`): whether it may use what is billed by usage is worked
/// out again. On this server from its next request on, on every other within the minute it keeps
/// an answer for itself. With Valkey out of reach the answer they share lapses on its own, which
/// is logged.
pub async fn forget_billing_answer(cache: Option<&dyn CacheBackend>, project_id: &str) {
    let key = project_id.trim().to_ascii_lowercase();
    if let Some(cache) = cache {
        if let Err(err) = forget_shared_verdict(cache, &key).await {
            tracing::warn!(
                "Could not tell every server that the billing of project {key} changed; the answer they share lapses within {} seconds: {err}",
                SHARED_APPROVAL_TTL.as_secs()
            );
        }
    }
    // Last, so that no gate takes the shared answer from before again.
    let mut gates = GATES_OF_THIS_PROCESS.lock();
    gates.retain(|gate| {
        let Some(gate) = gate.upgrade() else {
            return false;
        };
        let mut remembered = gate.lock();
        remembered.verdicts.delete(&key);
        remembered.forgotten += 1;
        true
    });
}

/// Moves the project's generation on, in which no answer from before is believed, and deletes the
/// answer.
async fn forget_shared_verdict(cache: &dyn CacheBackend, key: &str) -> Result<(), CacheError> {
    let generation = shared_generation_key(key);
    match cache.as_valkey() {
        Some(valkey) => {
            let ttl = SHARED_GENERATION_TTL;
            valkey.increment_with_expiry(&generation, ttl).await?;
        }
        None => {
            let current = cache.get(&generation).await?;
            let current = current.and_then(|it| it.parse::<u64>().ok()).unwrap_or(0);
            let next = current.saturating_add(1).to_string();
            cache.set(&generation, next, SHARED_GENERATION_TTL).await?;
        }
    }
    cache.delete(&shared_verdict_key(key)).await
}

/// PostgreSQL (+ optional Valkey & `BillingService`) pay-as-you-go billing
/// admission implementing [`PayAsYouGo`] and building [`ProjectAdmission`].
pub struct PgBillingProjectAdmission {
    pool: PgPool,
    billing_enabled: bool,
    plans: SubscriptionPlans,
    billing_service: Option<Arc<BillingService>>,
    cache: Option<Arc<dyn CacheBackend>>,
    clock: Arc<dyn CacheClock>,
    remembered: Arc<Mutex<RememberedVerdicts>>,
}

impl fmt::Debug for PgBillingProjectAdmission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgBillingProjectAdmission")
            .field("billing_enabled", &self.billing_enabled)
            .field("plans_count", &self.plans.plans().len())
            .field("has_billing_service", &self.billing_service.is_some())
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl PgBillingProjectAdmission {
    /// Creates a new PostgreSQL-backed billing admission gate.
    pub fn new(
        pool: PgPool,
        billing_enabled: bool,
        plans: SubscriptionPlans,
        billing_service: Option<Arc<BillingService>>,
        cache: Option<Arc<dyn CacheBackend>>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        let remembered = Arc::new(Mutex::new(RememberedVerdicts {
            verdicts: TtlCache::new(MAX_CACHED_PROJECTS),
            forgotten: 0,
        }));
        let mut gates = GATES_OF_THIS_PROCESS.lock();
        gates.retain(|gate| gate.strong_count() > 0);
        gates.push(Arc::downgrade(&remembered));
        drop(gates);
        Self {
            pool,
            billing_enabled,
            plans,
            billing_service,
            cache,
            clock,
            remembered,
        }
    }

    /// Convenience constructor using [`SystemClock`] and returning a ready
    /// [`ProjectAdmission`] checking both `Project.isBlocked` and PAYG billing.
    pub fn project_admission(
        pool: PgPool,
        billing_enabled: bool,
        plans: SubscriptionPlans,
        billing_service: Option<Arc<BillingService>>,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> ProjectAdmission {
        let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
        let payg = Arc::new(Self::new(
            pool.clone(),
            billing_enabled,
            plans,
            billing_service,
            cache,
            Arc::clone(&clock),
        ));
        ProjectAdmission::new(pool, payg, clock)
    }

    /// Wraps this gate into a [`ProjectAdmission`] that checks `Project.isBlocked`
    /// followed by this PAYG gate.
    pub fn into_project_admission(self: Arc<Self>) -> ProjectAdmission {
        ProjectAdmission::new(self.pool.clone(), self.clone(), Arc::clone(&self.clock))
    }

    /// Whether `BILLING_ENABLED` is active on this gate.
    pub fn is_billing_enabled(&self) -> bool {
        self.billing_enabled
    }

    /// Evaluates whether `project_id` may incur pay-as-you-go charges.
    pub async fn can_use_pay_as_you_go(&self, project_id: &str) -> Result<bool, IngestionKeyError> {
        self.can_use_pay_as_you_go_at(project_id, Utc::now()).await
    }

    /// Evaluates PAYG eligibility at an explicit `now` timestamp (for deterministic tests).
    pub async fn can_use_pay_as_you_go_at(
        &self,
        project_id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, IngestionKeyError> {
        self.can_use_pay_as_you_go_with_options(project_id, now, true)
            .await
    }

    /// Evaluates live pay-as-you-go eligibility for user-facing CRUD gates
    /// (creating or enabling `TelemetryIngestionKey` / active `Monitor` rows),
    /// skipping stale denial caches so adding a payment method unblocks the
    /// project immediately (Node's `PayAsYouGoBillingService.requirePayAsYouGo`
    /// with `allowStaleDenial = false`).
    pub async fn require_live(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        self.require_live_at(project_id, Utc::now()).await
    }

    /// Same as [`Self::require_live`] at an explicit `now` timestamp (for deterministic tests).
    pub async fn require_live_at(
        &self,
        project_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), IngestionKeyError> {
        if self
            .can_use_pay_as_you_go_with_options(project_id, now, false)
            .await?
        {
            Ok(())
        } else {
            Err(IngestionKeyError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string(),
            ))
        }
    }

    /// Whether `project_id` pays, for the features a trial without a card is
    /// held back from (`ou_db_pg::trial_features`; Node's
    /// `PayAsYouGoBillingService.paysForHeldBackFeatures`).
    ///
    /// True with billing off, and for a project that pays: a paid plan whose
    /// subscription is active, not trialing; a verified reseller agreement; a
    /// cloud marketplace purchase in force; or a payment method on file with
    /// the payment provider, on any plan. A trial, the Free plan and a project
    /// without a plan pay nothing until a card is on file.
    ///
    /// The card is answered from the one kept on the project while it is
    /// fresh, either way, as a card added on the billing page is kept at once.
    /// Otherwise the provider is asked and its answer kept. A provider failure
    /// is no answer either way: it is returned as
    /// [`IngestionKeyError::Unavailable`].
    pub async fn pays_for_held_back_features(
        &self,
        project_id: &str,
    ) -> Result<bool, IngestionKeyError> {
        self.pays_for_held_back_features_at(project_id, Utc::now())
            .await
    }

    /// Same as [`Self::pays_for_held_back_features`] at an explicit `now`
    /// (for deterministic tests).
    pub async fn pays_for_held_back_features_at(
        &self,
        project_id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, IngestionKeyError> {
        if !self.billing_enabled {
            return Ok(true);
        }
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(false);
        };
        let Some(setup) = self.find_billing_setup(project_uuid).await? else {
            return Ok(false);
        };

        // A paid plan whose subscription is active (a trial of one is not).
        let is_active = setup.subscription_status.as_deref().is_some_and(|status| {
            SubscriptionStatus::from_provider(status) == SubscriptionStatus::Active
        });
        if is_active {
            let paid_plan = setup
                .plan_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .and_then(|id| self.plans.by_id(id))
                .is_some_and(|plan| !plan.name().eq_ignore_ascii_case("Free"));
            if paid_plan {
                return Ok(true);
            }
        }

        // A verified reseller agreement.
        if let (Some(reseller_id), Some(_reseller_plan_id)) =
            (setup.reseller_id, setup.reseller_plan_id)
        {
            if self
                .has_redeemed_reseller_promo(project_uuid, reseller_id)
                .await?
            {
                return Ok(true);
            }
        }

        // A cloud marketplace purchase, while it is in force.
        if setup
            .billing_marketplace
            .as_deref()
            .is_some_and(|marketplace| !marketplace.trim().is_empty())
        {
            return Ok(setup
                .subscription_status
                .as_deref()
                .is_some_and(|status| SubscriptionStatus::from_provider(status).is_active()));
        }

        // A payment method on file, on any plan.
        let Some(customer_id) = setup
            .customer_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return Ok(false);
        };
        if let Some(kept) = usable_kept_payment_method(
            setup.has_payment_method,
            setup.payment_method_read_at,
            now,
            true,
        ) {
            return Ok(kept);
        }
        if let Some(provider) = self
            .billing_service
            .as_deref()
            .and_then(BillingService::provider_if_enabled)
        {
            let has_method = provider
                .has_payment_methods(customer_id)
                .await
                .map_err(|err| IngestionKeyError::Unavailable(err.to_string()))?;
            self.keep_payment_method(project_uuid, has_method, now, setup.payment_method_read_at)
                .await;
            return Ok(has_method);
        }
        // Without a payment provider configured, the column as kept (e.g. by
        // the provider's webhooks).
        Ok(setup.has_payment_method == Some(true))
    }

    async fn can_use_pay_as_you_go_with_options(
        &self,
        project_id: &str,
        now: DateTime<Utc>,
        allow_stale_denial: bool,
    ) -> Result<bool, IngestionKeyError> {
        if !self.billing_enabled {
            return Ok(true);
        }
        let key = project_id.trim().to_ascii_lowercase();
        let (cached, forgotten) = {
            let mut remembered = self.remembered.lock();
            let cached = remembered.verdicts.get(&key, self.clock.now());
            (cached, remembered.forgotten)
        };
        if let Some(cached) = cached {
            if cached.is_some() {
                return Ok(true);
            }
            if allow_stale_denial {
                return Ok(false);
            }
        }

        let authorization = self
            .check_through_shared_verdict(&key, now, allow_stale_denial)
            .await?;
        let ttl = if authorization.is_some() {
            AUTHORIZATION_CACHE_TTL
        } else {
            DENIAL_CACHE_TTL
        };
        let mut remembered = self.remembered.lock();
        if remembered.forgotten == forgotten {
            let now = self.clock.now();
            remembered.verdicts.set(&key, authorization, ttl, now);
        }
        Ok(authorization.is_some())
    }

    async fn check_through_shared_verdict(
        &self,
        project_key: &str,
        now: DateTime<Utc>,
        allow_stale_denial: bool,
    ) -> Result<Option<PaymentAuthorization>, IngestionKeyError> {
        let mut generation: Option<String> = None;
        if let Some(cache) = &self.cache {
            let gen_res = cache.get(&shared_generation_key(project_key)).await;
            let val_res = cache.get(&shared_verdict_key(project_key)).await;
            if let (Ok(gen_opt), Ok(val_opt)) = (gen_res, val_res) {
                let gen_str = gen_opt.unwrap_or_else(|| "0".to_string());
                if let Some(raw) = val_opt {
                    if let Some(parsed) = parse_shared_verdict(&raw, &gen_str) {
                        if parsed.is_some() || allow_stale_denial {
                            return Ok(parsed);
                        }
                    }
                }
                generation = Some(gen_str);
            }
        }

        let authorization = self
            .check_payment_authorization(project_key, now, allow_stale_denial)
            .await?;

        if let (Some(cache), Some(gen_str)) = (&self.cache, generation) {
            let verdict_str =
                authorization.map_or(NOT_AUTHORIZED, PaymentAuthorization::as_verdict_str);
            let value = format!("{verdict_str}|{gen_str}");
            let ttl = if authorization.is_some() {
                SHARED_APPROVAL_TTL
            } else {
                SHARED_DENIAL_TTL
            };
            let _ = cache
                .set(&shared_verdict_key(project_key), value, ttl)
                .await;
        }

        Ok(authorization)
    }

    async fn check_payment_authorization(
        &self,
        project_key: &str,
        now: DateTime<Utc>,
        allow_stale_denial: bool,
    ) -> Result<Option<PaymentAuthorization>, IngestionKeyError> {
        let Ok(project_uuid) = Uuid::parse_str(project_key) else {
            return Ok(None);
        };
        let Some(setup) = self.find_billing_setup(project_uuid).await? else {
            return Ok(None);
        };

        // 1. Verified reseller agreement.
        if let (Some(reseller_id), Some(_reseller_plan_id)) =
            (setup.reseller_id, setup.reseller_plan_id)
        {
            if self
                .has_redeemed_reseller_promo(project_uuid, reseller_id)
                .await?
            {
                return Ok(Some(PaymentAuthorization::Reseller));
            }
        }

        // 2. Cloud marketplace purchase.
        if setup
            .billing_marketplace
            .as_deref()
            .is_some_and(|m| !m.trim().is_empty())
        {
            let active = setup
                .subscription_status
                .as_deref()
                .is_some_and(|s| SubscriptionStatus::from_provider(s).is_active());
            return Ok(active.then_some(PaymentAuthorization::Marketplace));
        }

        // 3. Plan lookup.
        let Some(plan_id) = setup
            .plan_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let Some(plan) = self.plans.by_id(plan_id) else {
            return Ok(None);
        };

        // Paid plan -> authorized directly.
        if !plan.name().eq_ignore_ascii_case("Free") {
            return Ok(Some(PaymentAuthorization::PaidPlan));
        }

        // 4. Free plan requires customer ID + payment method on file.
        let Some(customer_id) = setup
            .customer_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };

        if let Some(kept) = usable_kept_payment_method(
            setup.has_payment_method,
            setup.payment_method_read_at,
            now,
            allow_stale_denial,
        ) {
            return Ok(kept.then_some(PaymentAuthorization::PaymentMethod));
        }

        // Live fallback to BillingService provider when configured.
        if let Some(provider) = self
            .billing_service
            .as_deref()
            .and_then(BillingService::provider_if_enabled)
        {
            let read_started_at = now;
            let has_method = provider
                .has_payment_methods(customer_id)
                .await
                .map_err(|err| IngestionKeyError::Unavailable(err.to_string()))?;
            self.keep_payment_method(
                project_uuid,
                has_method,
                read_started_at,
                setup.payment_method_read_at,
            )
            .await;
            return Ok(has_method.then_some(PaymentAuthorization::PaymentMethod));
        }

        // Without an external billing provider configured, fall back to the
        // column value if explicitly true (e.g. synced by Stripe webhooks).
        Ok((setup.has_payment_method == Some(true)).then_some(PaymentAuthorization::PaymentMethod))
    }

    async fn find_billing_setup(
        &self,
        project_id: Uuid,
    ) -> Result<Option<ProjectBillingSetup>, sqlx::Error> {
        let Some(row) = sqlx::query(FIND_BILLING_SETUP_SQL)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(ProjectBillingSetup {
            plan_id: row.try_get("plan_id")?,
            customer_id: row.try_get("customer_id")?,
            subscription_status: row.try_get("subscription_status")?,
            has_payment_method: row.try_get("has_payment_method")?,
            payment_method_read_at: row.try_get("payment_method_read_at")?,
            billing_marketplace: row.try_get("billing_marketplace")?,
            reseller_id: row.try_get("reseller_id")?,
            reseller_plan_id: row.try_get("reseller_plan_id")?,
        }))
    }

    async fn has_redeemed_reseller_promo(
        &self,
        project_id: Uuid,
        reseller_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let found: Option<Uuid> = sqlx::query_scalar(FIND_REDEEMED_RESELLER_PROMO_SQL)
            .bind(project_id)
            .bind(reseller_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(found.is_some())
    }

    async fn keep_payment_method(
        &self,
        project_id: Uuid,
        has_method: bool,
        read_started_at: DateTime<Utc>,
        previous_read_at: Option<DateTime<Utc>>,
    ) {
        let res = match previous_read_at {
            None => {
                sqlx::query(CAS_PAYMENT_METHOD_NULL_SQL)
                    .bind(project_id)
                    .bind(has_method)
                    .bind(read_started_at)
                    .execute(&self.pool)
                    .await
            }
            Some(prev) if prev < read_started_at => {
                sqlx::query(CAS_PAYMENT_METHOD_EQ_SQL)
                    .bind(project_id)
                    .bind(has_method)
                    .bind(read_started_at)
                    .bind(prev)
                    .execute(&self.pool)
                    .await
            }
            Some(_) => return,
        };
        if let Err(err) = res {
            tracing::warn!(
                %project_id,
                error = %err,
                "PgBillingProjectAdmission: could not persist paymentProviderHasPaymentMethod"
            );
        }
    }
}

fn parse_shared_verdict(raw: &str, generation: &str) -> Option<Option<PaymentAuthorization>> {
    let (verdict, gen_part) = raw.rsplit_once('|')?;
    if gen_part != generation {
        return None;
    }
    PaymentAuthorization::from_verdict_str(verdict)
}

fn usable_kept_payment_method(
    has_payment_method: Option<bool>,
    read_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    allow_stale_denial: bool,
) -> Option<bool> {
    let has = has_payment_method?;
    if !has && !allow_stale_denial {
        return None;
    }
    let read_at = read_at?;
    let age = now.signed_duration_since(read_at);
    let max_age = if has {
        ChronoDuration::from_std(KEPT_PAYMENT_METHOD_MAX_AGE)
            .unwrap_or_else(|_| ChronoDuration::hours(24))
    } else {
        ChronoDuration::from_std(KEPT_NO_PAYMENT_METHOD_MAX_AGE)
            .unwrap_or_else(|_| ChronoDuration::hours(1))
    };
    if age <= max_age {
        Some(has)
    } else {
        None
    }
}

#[async_trait]
impl PayAsYouGo for PgBillingProjectAdmission {
    async fn require(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        if self.can_use_pay_as_you_go(project_id).await? {
            Ok(())
        } else {
            Err(IngestionKeyError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string(),
            ))
        }
    }
}

/// The features a trial without a card is held back from open once the
/// project pays ([`PgBillingProjectAdmission::pays_for_held_back_features`]);
/// with billing off nothing is held back.
#[async_trait]
impl TrialFeatureGate for PgBillingProjectAdmission {
    fn holds_back(&self) -> bool {
        self.billing_enabled
    }

    async fn may_use(&self, project_id: &str) -> Result<bool, DbError> {
        self.pays_for_held_back_features(project_id)
            .await
            .map_err(|err| match err {
                IngestionKeyError::PaymentRequired(message) => DbError::PaymentRequired(message),
                IngestionKeyError::ProjectBlocked(message) => DbError::Forbidden(message),
                IngestionKeyError::Unavailable(message) => DbError::ServiceUnavailable(message),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_model_hooks::resource_rules::testing::seed;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A gate on a pool nothing listens on: any read fails.
    fn unreachable_gate(billing_enabled: bool) -> Result<PgBillingProjectAdmission, sqlx::Error> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(250))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        Ok(PgBillingProjectAdmission::new(
            pool,
            billing_enabled,
            SubscriptionPlans::from_env(Vec::<(&str, &str)>::new()),
            None,
            None,
            Arc::new(SystemClock),
        ))
    }

    #[tokio::test]
    async fn a_self_hosted_server_holds_nothing_back_and_reads_nothing() -> TestResult {
        let gate = unreachable_gate(false)?;
        assert!(!gate.holds_back());
        assert_eq!(gate.may_use("not read").await, Ok(true));
        Ok(())
    }

    #[tokio::test]
    async fn on_oneuptime_cloud_a_project_that_cannot_be_named_pays_nothing() -> TestResult {
        let gate = unreachable_gate(true)?;
        assert!(gate.holds_back());
        assert_eq!(gate.may_use("not-a-project-id").await, Ok(false));
        Ok(())
    }

    #[tokio::test]
    async fn on_oneuptime_cloud_a_database_that_cannot_be_read_is_no_answer() -> TestResult {
        let gate = unreachable_gate(true)?;
        let answer = gate.may_use("3c4a5b6d-0000-4000-8000-000000000001").await;
        assert!(
            matches!(answer, Err(DbError::ServiceUnavailable(_))),
            "{answer:?}"
        );
        Ok(())
    }

    #[test]
    fn payg_message_prompts_user_to_add_a_payment_method() {
        assert!(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.contains("Add a payment method"));
    }

    #[test]
    fn usable_kept_payment_method_skips_kept_denials_when_live() {
        let now = Utc::now();
        let five_mins_ago = now - ChronoDuration::minutes(5);
        // Kept approval is honored in both cached and live modes.
        assert_eq!(
            usable_kept_payment_method(Some(true), Some(five_mins_ago), now, true),
            Some(true)
        );
        assert_eq!(
            usable_kept_payment_method(Some(true), Some(five_mins_ago), now, false),
            Some(true)
        );
        // Kept denial is honored for ingest admission (allow_stale_denial = true),
        // but ignored for live CRUD gates (allow_stale_denial = false).
        assert_eq!(
            usable_kept_payment_method(Some(false), Some(five_mins_ago), now, true),
            Some(false)
        );
        assert_eq!(
            usable_kept_payment_method(Some(false), Some(five_mins_ago), now, false),
            None
        );
        // Expired kept approval returns None.
        let two_days_ago = now - ChronoDuration::hours(48);
        assert_eq!(
            usable_kept_payment_method(Some(true), Some(two_days_ago), now, true),
            None
        );
    }

    #[test]
    fn verdict_strings_and_shared_parsing_round_trip() {
        for auth in [
            PaymentAuthorization::PaymentMethod,
            PaymentAuthorization::PaidPlan,
            PaymentAuthorization::Reseller,
            PaymentAuthorization::Marketplace,
        ] {
            let s = auth.as_verdict_str();
            assert_eq!(PaymentAuthorization::from_verdict_str(s), Some(Some(auth)));
            assert_eq!(
                parse_shared_verdict(&format!("{s}|g1"), "g1"),
                Some(Some(auth))
            );
            assert_eq!(parse_shared_verdict(&format!("{s}|g2"), "g1"), None);
        }
        assert_eq!(
            PaymentAuthorization::from_verdict_str(NOT_AUTHORIZED),
            Some(None)
        );
        assert_eq!(PaymentAuthorization::from_verdict_str("bogus"), None);
        assert_eq!(parse_shared_verdict("no-pipe", "g1"), None);
    }

    #[tokio::test]
    async fn billing_admission_evaluates_reseller_marketplace_paid_free_and_caches_on_live_pg(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let plans = SubscriptionPlans::from_env([
            ("SUBSCRIPTION_PLAN_FREE", "Free,plan_free,0,0,0,0"),
            ("SUBSCRIPTION_PLAN_GROWTH", "Growth,plan_growth,10,100,1,10"),
        ]);
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
        let gate = Arc::new(PgBillingProjectAdmission::new(
            pool.clone(),
            true,
            plans.clone(),
            None,
            Some(Arc::clone(&cache)),
            Arc::new(SystemClock),
        ));
        assert!(format!("{gate:?}").contains("PgBillingProjectAdmission"));
        assert!(gate.is_billing_enabled());
        let _pa = PgBillingProjectAdmission::project_admission(
            pool.clone(),
            false,
            plans.clone(),
            None,
            None,
        );
        let _pa2 = Arc::clone(&gate).into_project_admission();

        let p_reseller = Uuid::new_v4();
        let reseller_id = Uuid::new_v4();
        let reseller_plan_id = Uuid::new_v4();
        let p_mkt_active = Uuid::new_v4();
        let p_mkt_inactive = Uuid::new_v4();
        let p_paid_trial = Uuid::new_v4();
        let p_free_card = Uuid::new_v4();
        let p_free_nocard = Uuid::new_v4();
        let p_unknown_plan = Uuid::new_v4();
        let now = Utc::now();

        for (pid, slug, plan, cust, status, has_pm, pm_at, mkt, r_id, r_plan) in [
            (
                p_reseller,
                "p-res",
                None,
                None,
                None,
                None,
                None,
                None,
                Some(reseller_id),
                Some(reseller_plan_id),
            ),
            (
                p_mkt_active,
                "p-mkta",
                None,
                None,
                Some("active"),
                None,
                None,
                Some("aws"),
                None,
                None,
            ),
            (
                p_mkt_inactive,
                "p-mkti",
                None,
                None,
                Some("canceled"),
                None,
                None,
                Some("aws"),
                None,
                None,
            ),
            (
                p_paid_trial,
                "p-paid",
                Some("plan_growth"),
                None,
                Some("trialing"),
                None,
                None,
                None,
                None,
                None,
            ),
            (
                p_free_card,
                "p-freec",
                Some("plan_free"),
                Some("cus_1"),
                Some("active"),
                Some(true),
                Some(now),
                None,
                None,
                None,
            ),
            (
                p_free_nocard,
                "p-freen",
                Some("plan_free"),
                Some("cus_2"),
                Some("active"),
                Some(false),
                Some(now),
                None,
                None,
                None,
            ),
            (
                p_unknown_plan,
                "p-unk",
                Some("plan_of_another_account"),
                Some("cus_3"),
                Some("active"),
                Some(true),
                Some(now),
                None,
                None,
                None,
            ),
        ] {
            seed(
                &pool,
                &pid.to_string(),
                "Project",
                serde_json::json!({ "_id": pid, "name": slug, "slug": slug }),
            )
            .await?;
            let mut tx = pool.begin().await?;
            sqlx::query("SET LOCAL session_replication_role = replica")
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                r#"UPDATE "Project"
                   SET "paymentProviderPlanId" = $2,
                       "paymentProviderCustomerId" = $3,
                       "paymentProviderSubscriptionStatus" = $4,
                       "paymentProviderHasPaymentMethod" = $5,
                       "paymentProviderPaymentMethodReadAt" = $6,
                       "billingMarketplace" = $7,
                       "resellerId" = $8,
                       "resellerPlanId" = $9
                   WHERE "_id" = $1"#,
            )
            .bind(pid)
            .bind(plan)
            .bind(cust)
            .bind(status)
            .bind(has_pm)
            .bind(pm_at)
            .bind(mkt)
            .bind(r_id)
            .bind(r_plan)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"INSERT INTO "PromoCode" ("_id", "promoCodeId", "projectId", "resellerId", "isPromoCodeUsed", "version", "createdAt", "updatedAt")
               VALUES ($1, 'PROMO-1', $2, $3, TRUE, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(p_reseller)
        .bind(reseller_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        // Reseller authorized + cached + held-back features allowed.
        assert!(gate.can_use_pay_as_you_go(&p_reseller.to_string()).await?);
        assert!(gate.can_use_pay_as_you_go(&p_reseller.to_string()).await?); // local cache hit
        assert!(
            gate.pays_for_held_back_features(&p_reseller.to_string())
                .await?
        );
        forget_billing_answer(Some(cache.as_ref()), &p_reseller.to_string()).await;

        // Marketplace active vs inactive.
        assert!(
            gate.can_use_pay_as_you_go(&p_mkt_active.to_string())
                .await?
        );
        assert!(
            gate.pays_for_held_back_features(&p_mkt_active.to_string())
                .await?
        );
        assert!(
            !gate
                .can_use_pay_as_you_go(&p_mkt_inactive.to_string())
                .await?
        );
        assert!(
            !gate
                .pays_for_held_back_features(&p_mkt_inactive.to_string())
                .await?
        );

        // Paid plan (trialing): PAYG allowed, held-back features denied until active/card.
        assert!(
            gate.can_use_pay_as_you_go(&p_paid_trial.to_string())
                .await?
        );
        assert!(
            !gate
                .pays_for_held_back_features(&p_paid_trial.to_string())
                .await?
        );

        // Free plan with card vs without card (plus require_live and PayAsYouGo::require).
        gate.require_live(&p_free_card.to_string()).await?;
        gate.require(&p_free_card.to_string()).await?;
        assert!(
            gate.pays_for_held_back_features(&p_free_card.to_string())
                .await?
        );
        assert!(gate.require(&p_free_nocard.to_string()).await.is_err());
        assert!(gate.require_live(&p_free_nocard.to_string()).await.is_err());
        assert!(
            !gate
                .pays_for_held_back_features(&p_free_nocard.to_string())
                .await?
        );

        // A plan this server does not know pays for nothing, whatever card is on file.
        let unknown_plan = p_unknown_plan.to_string();
        assert!(!gate.can_use_pay_as_you_go(&unknown_plan).await?);

        // keep_payment_method CAS NULL -> EQ -> stale skip.
        gate.keep_payment_method(p_paid_trial, true, now, None)
            .await;
        gate.keep_payment_method(
            p_paid_trial,
            false,
            now + ChronoDuration::seconds(5),
            Some(now),
        )
        .await;
        gate.keep_payment_method(
            p_paid_trial,
            true,
            now,
            Some(now + ChronoDuration::seconds(5)),
        )
        .await;
        Ok(())
    }
}
