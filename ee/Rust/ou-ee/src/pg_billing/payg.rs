//! Pay-as-you-go billing admission verdicts and Valkey CAS cache.

use super::store_core::{billing_err_str, parse_cached_verdict};
use super::*;
use crate::billing::{
    BillingError, BillingProvider, LiveUsageAuthorization, MeteredPaymentCheck, SubscriptionPlans,
};
use crate::server::or_logged;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, NaiveTime, Utc};
use ou_cache::CacheBackend;
use ou_model_hooks::rum_application::replay_plan::ReplayPlans;
use ou_telemetry::forget_billing_answer;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// Pay-As-You-Go Service (Shared Valkey `billing-admission` Verdicts + CAS)
// ============================================================================

/// Maximum age in seconds to trust a cached negative payment-method reading so a missed
/// `payment_method.attached` webhook heals within one hour.
const KEPT_NO_PAYMENT_METHOD_MAX_AGE_SECS: i64 = 3_600;

/// Pay-as-you-go authorization verdict stored in Valkey `billing-admission-{projectId}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaygVerdict {
    /// Free plan with a payment method on file.
    PaymentMethod,
    /// Paid subscription plan.
    PaidPlan,
    /// Redeemed reseller promo license.
    Reseller,
    /// Cloud marketplace billed project.
    Marketplace,
    /// Not authorized for pay-as-you-go usage.
    None,
}

impl PaygVerdict {
    /// Wire value stored in Valkey (`PayAsYouGoBillingService.ts`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PaymentMethod => "payment-method",
            Self::PaidPlan => "paid-plan",
            Self::Reseller => "reseller",
            Self::Marketplace => "marketplace",
            Self::None => "none",
        }
    }

    /// Parses a stored Valkey verdict word.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "payment-method" => Some(Self::PaymentMethod),
            "paid-plan" => Some(Self::PaidPlan),
            "reseller" => Some(Self::Reseller),
            "marketplace" => Some(Self::Marketplace),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// Whether the verdict authorizes usage charges.
    pub fn is_allowed(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Shared PostgreSQL + Valkey pay-as-you-go eligibility service (`PayAsYouGoBillingService.ts`).
#[derive(Clone)]
pub struct PgPayAsYouGoService {
    store: Arc<PgBillingStore>,
    cache: Option<Arc<dyn CacheBackend>>,
    plans: SubscriptionPlans,
}

impl fmt::Debug for PgPayAsYouGoService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgPayAsYouGoService")
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl PgPayAsYouGoService {
    /// Creates a new [`PgPayAsYouGoService`].
    pub fn new(
        store: Arc<PgBillingStore>,
        cache: Option<Arc<dyn CacheBackend>>,
        plans: SubscriptionPlans,
    ) -> Self {
        Self {
            store,
            cache,
            plans,
        }
    }

    /// Node's GlobalCache key for a project's verdict (`billing-admission-<projectId>`).
    pub fn verdict_key(project_id: Uuid) -> String {
        format!("{BILLING_ADMISSION_NAMESPACE}-{project_id}")
    }

    /// Monthly and yearly Stripe price IDs of every non-Free subscription plan
    /// (`MeteredReportVisits.getPaidPlanIds`).
    pub(crate) fn paid_plan_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        for plan in self.plans.plans() {
            for id in [plan.monthly_plan_id(), plan.yearly_plan_id()]
                .into_iter()
                .flatten()
                .filter(|id| !id.is_empty() && !self.plans.is_free_plan(id))
            {
                ids.push(id.to_string());
            }
        }
        ids
    }

    /// Whether the plan the project is on now comes with Session Replay: on a lower one nobody in
    /// it may open a recording.
    pub(crate) async fn is_replay_in_plan(&self, project_id: Uuid) -> Result<bool, String> {
        let plan_id: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "paymentProviderPlanId" FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(billing_err_str)?;
        let plans = ReplayPlans::sold(self.plans.clone());
        Ok(plans.include_replay(plan_id.flatten().as_deref()))
    }

    /// Node's GlobalCache key for a project's generation (`billing-admission-<projectId>-generation`).
    pub fn generation_key(project_id: Uuid) -> String {
        format!("{BILLING_ADMISSION_NAMESPACE}-{project_id}-generation")
    }

    async fn read_generation(&self, project_id: Uuid) -> u64 {
        let Some(cache) = self.cache.as_ref() else {
            return 0;
        };
        cache
            .get(&Self::generation_key(project_id))
            .await
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    }

    /// Has every server work out again whether `project_id` may use what is billed by usage
    /// (never fails).
    pub async fn invalidate(&self, project_id: Uuid) {
        forget_billing_answer(self.cache.as_deref(), &project_id.to_string()).await;
    }

    /// Compare-and-sets `Project.paymentProviderHasPaymentMethod` and
    /// `Project.paymentProviderPaymentMethodReadAt` only when no newer read was recorded.
    pub async fn keep_payment_method(
        &self,
        project_id: Uuid,
        has_payment_method: bool,
        read_started_at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderHasPaymentMethod" = $2,
                   "paymentProviderPaymentMethodReadAt" = $3
               WHERE _id = $1
                 AND "deletedAt" IS NULL
                 AND (
                     "paymentProviderPaymentMethodReadAt" IS NULL
                     OR "paymentProviderPaymentMethodReadAt" < $3
                 )"#,
        )
        .bind(project_id)
        .bind(has_payment_method)
        .bind(read_started_at)
        .execute(&self.store.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Re-reads whether `customer_id` has a payment method at `provider`, CAS-stores it on
    /// the project, and invalidates Valkey `billing-admission` (`refreshKeptPaymentMethod`).
    pub async fn refresh_kept_payment_method(
        &self,
        customer_id: &str,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let Some(project_id) = self
            .store
            .find_project_by_customer_id(customer_id)
            .await
            .map_err(billing_err_str)?
        else {
            return Ok(false);
        };
        let has_pm = provider
            .has_payment_methods(customer_id)
            .await
            .map_err(billing_err_str)?;
        self.keep_payment_method(project_id, has_pm, now)
            .await
            .map_err(billing_err_str)?;
        self.invalidate(project_id).await;
        Ok(true)
    }

    /// Evaluates the pay-as-you-go verdict for `project_id`, reading/writing the shared
    /// Valkey `billing-admission` cache under generation-guarded semantics.
    pub async fn evaluate_verdict(
        &self,
        project_id: Uuid,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
        use_cache: bool,
        now: DateTime<Utc>,
    ) -> Result<PaygVerdict, String> {
        self.evaluate_verdict_with_policy(
            project_id,
            is_billing_enabled,
            provider,
            use_cache,
            use_cache,
            now,
        )
        .await
    }

    /// Evaluates the pay-as-you-go verdict with explicit `use_cache` and `allow_stale_denial`
    /// semantics, matching Node's `PayAsYouGoBillingService.canUsePayAsYouGo`.
    async fn evaluate_verdict_with_policy(
        &self,
        project_id: Uuid,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
        use_cache: bool,
        allow_stale_denial: bool,
        now: DateTime<Utc>,
    ) -> Result<PaygVerdict, String> {
        if !is_billing_enabled {
            return Ok(PaygVerdict::PaidPlan);
        }
        let gen_before = self.read_generation(project_id).await;
        if use_cache {
            if let Some(cache) = self.cache.as_ref() {
                if let Ok(Some(raw)) = cache.get(&Self::verdict_key(project_id)).await {
                    if let Some(verdict) = parse_cached_verdict(&raw, gen_before) {
                        if verdict.is_allowed() || allow_stale_denial {
                            return Ok(verdict);
                        }
                    }
                }
            }
        }

        let verdict = self
            .compute_verdict(project_id, provider, use_cache, allow_stale_denial, now)
            .await?;

        if let Some(cache) = self.cache.as_ref() {
            let gen_after = self.read_generation(project_id).await;
            if gen_after == gen_before {
                let ttl = if verdict.is_allowed() {
                    Duration::from_secs(ADMISSION_APPROVAL_TTL_SECS)
                } else {
                    Duration::from_secs(ADMISSION_DENIAL_TTL_SECS)
                };
                let encoded = format!("{}|{gen_before}", verdict.as_str());
                let _ = cache
                    .set(&Self::verdict_key(project_id), encoded, ttl)
                    .await;
            }
        }
        Ok(verdict)
    }

    /// `checkPaymentAuthorization`, in the same order as the telemetry's own check
    /// ([`ou_telemetry::PgBillingProjectAdmission`]), which reads what this one leaves in Valkey.
    async fn compute_verdict(
        &self,
        project_id: Uuid,
        provider: Option<&dyn BillingProvider>,
        trust_kept_payment_method: bool,
        allow_stale_denial: bool,
        now: DateTime<Utc>,
    ) -> Result<PaygVerdict, String> {
        type SetupRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<bool>,
            Option<DateTime<Utc>>,
            Option<String>,
            Option<Uuid>,
            Option<Uuid>,
        );
        let row: Option<SetupRow> = sqlx::query_as(
            r#"SELECT "paymentProviderPlanId", "paymentProviderCustomerId",
                      "paymentProviderSubscriptionStatus", "paymentProviderHasPaymentMethod",
                      "paymentProviderPaymentMethodReadAt", "billingMarketplace",
                      "resellerId", "resellerPlanId"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(billing_err_str)?;

        let Some((
            plan_id,
            customer_id,
            subscription_status,
            kept_has_pm,
            kept_read_at,
            billing_marketplace,
            reseller_id,
            reseller_plan_id,
        )) = row
        else {
            return Ok(PaygVerdict::None);
        };

        if let (Some(rid), Some(_)) = (reseller_id, reseller_plan_id) {
            let redeemed: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT _id FROM "PromoCode"
                   WHERE "projectId" = $1 AND "resellerId" = $2
                     AND "isPromoCodeUsed" = true AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(rid)
            .fetch_optional(&self.store.pool)
            .await
            .map_err(billing_err_str)?;
            if redeemed.is_some() {
                return Ok(PaygVerdict::Reseller);
            }
        }

        // The marketplace bills the usage for as long as the purchase is in force, whatever the
        // project's plan: one that is suspended or ended pays for nothing.
        if billing_marketplace.is_some_and(|marketplace| !marketplace.is_empty()) {
            let in_force =
                subscription_status.is_some_and(|status| is_subscription_status_active(&status));
            return Ok(if in_force {
                PaygVerdict::Marketplace
            } else {
                PaygVerdict::None
            });
        }

        // A plan this server does not sell pays for nothing, whatever card is on file.
        let plan_id = plan_id.filter(|id| !id.is_empty());
        let plan = plan_id.as_deref().and_then(|id| self.plans.by_id(id));
        match plan.map(|plan| plan.name()) {
            None => return Ok(PaygVerdict::None),
            Some("Free") => {}
            Some(_) => return Ok(PaygVerdict::PaidPlan),
        }

        if trust_kept_payment_method {
            if let (Some(has_pm), Some(read_at)) = (kept_has_pm, kept_read_at) {
                let max_age = if has_pm {
                    KEPT_PAYMENT_METHOD_MAX_AGE_SECS
                } else {
                    KEPT_NO_PAYMENT_METHOD_MAX_AGE_SECS
                };
                if now.signed_duration_since(read_at).num_seconds() <= max_age
                    && (has_pm || allow_stale_denial)
                {
                    return Ok(if has_pm {
                        PaygVerdict::PaymentMethod
                    } else {
                        PaygVerdict::None
                    });
                }
            }
        }

        if let (Some(cid), Some(prov)) = (customer_id.as_deref(), provider) {
            let has_pm = prov
                .has_payment_methods(cid)
                .await
                .map_err(billing_err_str)?;
            let kept = self.keep_payment_method(project_id, has_pm, now).await;
            let flipped = matches!(kept, Ok(true)) && kept_has_pm != Some(has_pm);
            or_logged(
                kept,
                format_args!(
                    "Whether project {project_id} has a payment method could not be written"
                ),
            );
            if flipped {
                self.invalidate(project_id).await;
            }
            return Ok(if has_pm {
                PaygVerdict::PaymentMethod
            } else {
                PaygVerdict::None
            });
        }

        if kept_has_pm == Some(true) {
            return Ok(PaygVerdict::PaymentMethod);
        }
        let method_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.store.pool)
        .await
        .map_err(billing_err_str)?;
        Ok(if method_count > 0 {
            PaygVerdict::PaymentMethod
        } else {
            PaygVerdict::None
        })
    }

    /// User-facing pay-as-you-go check (`PayAsYouGoBillingService.canUsePayAsYouGo`).
    pub async fn can_use_pay_as_you_go(
        &self,
        project_id: Uuid,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let verdict = self
            .evaluate_verdict(project_id, is_billing_enabled, provider, false, now)
            .await?;
        Ok(verdict.is_allowed())
    }

    /// User-facing CRUD gate (`PayAsYouGoBillingService.requirePayAsYouGo` with
    /// `useCache: true, allowStaleDenial: false`): reuses fresh positive cached or kept answers
    /// without duplicating live provider calls, while bypassing stale denials so newly added
    /// payment methods take effect immediately.
    pub async fn require_pay_as_you_go(
        &self,
        project_id: Uuid,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let verdict = self
            .evaluate_verdict_with_policy(
                project_id,
                is_billing_enabled,
                provider,
                true,
                false,
                now,
            )
            .await?;
        Ok(verdict.is_allowed())
    }

    /// When `project_id`'s telemetry starts to be billed, or none when all of it is
    /// (`getTelemetryBillingStartDate`): the first whole UTC day after its first
    /// authorized billing pass, since a day's usage cannot be told apart by the hour. The
    /// payment provider is asked for that moment once, and it is kept on the project. An
    /// agreement - a reseller's, or a plan paid by invoice - bills all of it. So does a cloud
    /// marketplace's, from the moment kept on, where there is one: a purchase that took over
    /// from one that had ended is not billed for what was used before.
    pub async fn telemetry_billing_start(
        &self,
        project_id: Uuid,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, String> {
        let verdict = self
            .evaluate_verdict(project_id, true, Some(provider), true, now)
            .await?;
        if !verdict.is_allowed() {
            return Err(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string());
        }
        if matches!(verdict, PaygVerdict::Reseller) {
            return Ok(None);
        }
        type SetupRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<DateTime<Utc>>,
        );
        let setup: Option<SetupRow> = sqlx::query_as(
            r#"SELECT "paymentProviderCustomerId", "paymentProviderPlanId",
                      "paymentProviderSubscriptionId", "meteredBillingStartsAt"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(billing_err_str)?;
        let first_whole_day_after = |started: DateTime<Utc>| {
            let next_day = started.date_naive() + ChronoDuration::days(1);
            next_day.and_time(NaiveTime::MIN).and_utc()
        };
        if matches!(verdict, PaygVerdict::Marketplace) {
            let kept = setup.and_then(|(.., kept)| kept);
            return Ok(kept.map(first_whole_day_after));
        }
        let Some((Some(customer_id), plan_id, subscription_id, kept)) = setup else {
            return Err(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string());
        };
        if self
            .is_paid_by_invoice(&customer_id, plan_id, subscription_id, provider)
            .await?
        {
            return Ok(None);
        }
        let started = match kept {
            Some(kept) => kept,
            None => {
                let started = provider
                    .metered_billing_start(&customer_id, now)
                    .await
                    .map_err(billing_err_str)?;
                self.keep_metered_billing_start(project_id, started)
                    .await
                    .map_err(billing_err_str)?
            }
        };
        Ok(Some(first_whole_day_after(started)))
    }

    /// Keeps when a project's metered usage starts to be billed, once: the moment kept,
    /// which is another report's when two asked at the same time.
    async fn keep_metered_billing_start(
        &self,
        project_id: Uuid,
        started: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, sqlx::Error> {
        sqlx::query_scalar(
            r#"UPDATE "Project"
               SET "meteredBillingStartsAt" = COALESCE("meteredBillingStartsAt", $2)
               WHERE _id = $1
               RETURNING "meteredBillingStartsAt""#,
        )
        .bind(project_id)
        .bind(started)
        .fetch_one(&self.store.pool)
        .await
    }

    /// Whether a paid plan's own subscription, billed to the project's own customer, is
    /// active and collected by invoice (`hasInvoiceAgreement`): its contract bills its
    /// usage already.
    async fn is_paid_by_invoice(
        &self,
        customer_id: &str,
        plan_id: Option<String>,
        subscription_id: Option<String>,
        provider: &dyn BillingProvider,
    ) -> Result<bool, String> {
        let (Some(plan_id), Some(subscription_id)) = (plan_id, subscription_id) else {
            return Ok(false);
        };
        let is_paid = self
            .plans
            .by_id(&plan_id)
            .is_some_and(|plan| !self.plans.is_free_plan(&plan_id) && plan.name() != "Free");
        if !is_paid {
            return Ok(false);
        }
        let subscription = provider
            .get_subscription(&subscription_id)
            .await
            .map_err(billing_err_str)?;
        Ok(subscription.customer_id == customer_id
            && subscription.collection_method.as_deref() == Some("send_invoice")
            && subscription.status == "active")
    }

    /// Live pay-as-you-go check minting a [`LiveUsageAuthorization`] token when allowed.
    pub async fn authorize_usage_now(
        &self,
        project_id: Uuid,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
        now: DateTime<Utc>,
    ) -> Result<Option<LiveUsageAuthorization>, String> {
        let allowed = self
            .can_use_pay_as_you_go(project_id, is_billing_enabled, provider, now)
            .await?;
        Ok(allowed
            .then(|| LiveUsageAuthorization::new(project_id.to_string(), now.timestamp_millis())))
    }
}

/// [`MeteredPaymentCheck`] implementation backed by [`PgPayAsYouGoService`].
#[derive(Debug)]
pub struct PgMeteredPaymentCheck<'a> {
    payg: &'a PgPayAsYouGoService,
    provider: &'a dyn BillingProvider,
    now: DateTime<Utc>,
}

impl<'a> PgMeteredPaymentCheck<'a> {
    /// Creates a new metered payment check.
    pub fn new(
        payg: &'a PgPayAsYouGoService,
        provider: &'a dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            payg,
            provider,
            now,
        }
    }
}

#[async_trait]
impl MeteredPaymentCheck for PgMeteredPaymentCheck<'_> {
    async fn require_metered_subscription_payment(
        &self,
        customer_id: &str,
        live_authorization: Option<&LiveUsageAuthorization>,
    ) -> Result<(), BillingError> {
        let Some(project_id) = self
            .payg
            .store
            .find_project_by_customer_id(customer_id)
            .await
            .map_err(|e| BillingError::Api(e.to_string()))?
        else {
            return Err(BillingError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string(),
            ));
        };
        if let Some(auth) = live_authorization {
            if auth.project_id() == project_id.to_string()
                && self
                    .now
                    .timestamp_millis()
                    .saturating_sub(auth.decided_at_ms())
                    <= LIVE_AUTHORIZATION_REUSED_FOR_MS
            {
                return Ok(());
            }
        }
        let allowed = self
            .payg
            .can_use_pay_as_you_go(project_id, true, Some(self.provider), self.now)
            .await
            .map_err(BillingError::Api)?;
        if allowed {
            Ok(())
        } else {
            Err(BillingError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string(),
            ))
        }
    }
}
