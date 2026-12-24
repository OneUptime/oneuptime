//! AI credits, as Node's `AIBillingService` keeps them: what Auto Recharge is set to and
//! whether it can run, and charging the project's payment method - by hand, or automatically
//! when the credits run low - to add credits to the `Project` row in one statement.
//!
//! One recharge of a project runs at a time on every server: the recharge lock is Node's
//! (`mutex:AIBillingService.recharge-<projectId>` in Valkey), and a failed automatic charge is
//! remembered where Node remembers it (`ai-auto-recharge-failed-<projectId>`, an hour), so
//! Auto Recharge waits before it tries the card again. Without Valkey there is no lock, and
//! Auto Recharge does not run: two servers could each charge the card.
//!
//! The charge itself is the payment provider's: an [`AiCreditCharger`] (Stripe, or the cloud
//! marketplace that bills the project).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ou_billing::{payment_not_completed_message, BalanceRecharged};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, DistributedLock, LockLease, RenewableLockGuard,
    RenewableLockOptions,
};
use ou_db_pg::DbError;
use rand::Rng;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::daily_limits::to_iso_string;
use crate::notifications::{
    should_send_ai_credit_recharge_failed_notice, AiAutoRechargeFailedOwnerNotice,
    AiBalanceRechargeOwnerNotice, AiNotificationSender, NoopAiNotificationSender,
    OperatorSlackMessage, OperatorSlackNotice, OwnerEmailMessage,
};
use crate::store::{ProjectAiRow, ProjectAiStore, ProjectBillingDetails};

/// The recharge lock's namespace (`AI_RECHARGE_LOCK_NAMESPACE`).
pub const AI_RECHARGE_LOCK_NAMESPACE: &str = "AIBillingService.recharge";

/// Where a failed automatic charge is remembered (`AI_AUTO_RECHARGE_FAILED_NAMESPACE`).
pub const AI_AUTO_RECHARGE_FAILED_NAMESPACE: &str = "ai-auto-recharge-failed";

/// How long Auto Recharge waits after a failed charge (`AUTO_RECHARGE_RETRY_AFTER_IN_SECONDS`).
pub const AUTO_RECHARGE_RETRY_AFTER: Duration = Duration::from_secs(60 * 60);

/// How long the recharge lock lasts (`RECHARGE_LOCK_TIMEOUT_IN_MS`).
pub const RECHARGE_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a recharge waits for one already under way (`RECHARGE_LOCK_ACQUIRE_TIMEOUT_IN_MS`).
pub const RECHARGE_LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// A recharge where AI is not billed.
pub const BILLING_NOT_ENABLED_MESSAGE: &str = "Billing is not enabled";

/// A card recharge of a project without a payment method.
pub const NO_PAYMENT_METHODS_MESSAGE: &str = "No payment methods found for the project. Please add a payment method in Project Settings to continue.";

/// The invoice item a card recharge is billed as.
pub const AI_BALANCE_RECHARGE_ITEM: &str = "AI Balance Recharge";

/// A recharge on a server that has no payment provider to charge.
pub const NO_PAYMENT_PROVIDER_MESSAGE: &str =
    "AI credits cannot be recharged: this server has no payment provider to charge.";

/// Whether Auto Recharge can run (`AutoRechargeState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutoRechargeState {
    /// It is not set up.
    Off,
    /// It runs when the credits fall low.
    Ready,
    /// Its last charge failed, within the hour: it waits.
    Failed,
}

/// What Auto Recharge is set to (`AutoRechargeSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoRechargeSettings {
    /// On, with an amount and a balance to recharge at.
    pub is_set_up: bool,
    /// What it adds, in US dollars.
    pub recharge_by_in_usd: i64,
    /// The balance it adds at, in US dollars.
    pub when_balance_falls_to_in_usd: i64,
}

/// A change to Auto Recharge being saved (`AiAutoRechargeChange`): the recharge it starts is
/// the saver's, not automatic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AutoRechargeChange {
    /// Whether it is turned on.
    pub enable_auto_recharge_ai_balance: bool,
    /// What it adds, when changed.
    pub auto_ai_recharge_by_balance_in_usd: Option<i64>,
    /// The balance it adds at, when changed.
    pub auto_recharge_ai_when_current_balance_falls_in_usd: Option<i64>,
    /// Charges now even after a recent failure: the saver just put the card right.
    pub ignore_recent_failure: bool,
}

/// What Auto Recharge is set to, on the row or as `change` sets it (`getAutoRechargeSettings`).
pub fn auto_recharge_settings(
    project: &ProjectAiRow,
    change: Option<&AutoRechargeChange>,
) -> AutoRechargeSettings {
    let is_enabled = change.map_or(project.enable_auto_recharge_ai_balance, |change| {
        change.enable_auto_recharge_ai_balance
    });
    let recharge_by_in_usd = change
        .and_then(|change| change.auto_ai_recharge_by_balance_in_usd)
        .unwrap_or(project.auto_ai_recharge_by_balance_in_usd);
    let when_balance_falls_to_in_usd = change
        .and_then(|change| change.auto_recharge_ai_when_current_balance_falls_in_usd)
        .unwrap_or(project.auto_recharge_ai_when_current_balance_falls_in_usd);
    AutoRechargeSettings {
        is_set_up: is_enabled && recharge_by_in_usd > 0 && when_balance_falls_to_in_usd > 0,
        recharge_by_in_usd,
        when_balance_falls_to_in_usd,
    }
}

/// Set up, and below the balance it recharges at (`needsRecharge`).
fn needs_recharge(project: &ProjectAiRow, change: Option<&AutoRechargeChange>) -> bool {
    let settings = auto_recharge_settings(project, change);
    settings.is_set_up
        && i128::from(project.ai_current_balance_in_usd_cents)
            < i128::from(settings.when_balance_falls_to_in_usd) * 100
}

/// A charge of the project's payment method, invoiced (`generateInvoiceAndChargeCustomer`).
#[derive(Debug, Clone, PartialEq)]
pub struct CustomerCharge {
    /// The project's customer at the payment provider.
    pub customer_id: Option<String>,
    /// What the invoice item says (`AI Balance Recharge`).
    pub item: &'static str,
    /// What is charged, in US dollars.
    pub amount_in_usd: f64,
    /// Whether the invoice is sent by email (`sendInvoicesByEmail`).
    pub send_invoice_by_email: bool,
    /// Who it is sent to (`financeAccountingEmail`, as `Email.parseList` reads it).
    pub recipient_emails: Vec<String>,
    /// The project.
    pub project_id: Uuid,
    /// Whether it fills low credits up, rather than adding an amount that somebody chose.
    pub fills_low_balance: bool,
}

/// Why a charge did not go through.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChargeError {
    /// The payment provider refused the payment (a Stripe error): its words, if it gave any.
    #[error("The payment provider refused the payment: {0}")]
    Refused(String),
    /// The payment provider's answer did not come: the payment may have gone through, and the
    /// credits are added later if it did.
    #[error("{0}")]
    OutcomeUnknown(String),
    /// Anything else, as the caller is told it.
    #[error(transparent)]
    Failed(#[from] DbError),
}

impl ChargeError {
    /// The error the person who asked for the recharge sees (`toPaymentRefusalForWhoAsked`):
    /// the provider's refusal in its words, with where to put the payment method right.
    fn for_who_asked(self) -> DbError {
        match self {
            Self::Refused(words) => DbError::BadData(payment_not_completed_message(&words)),
            Self::OutcomeUnknown(words) => DbError::ServiceUnavailable(words),
            Self::Failed(error) => error,
        }
    }

    /// The error an automatic charge ends with: logged where it ran.
    fn into_logged(self) -> DbError {
        match self {
            Self::Refused(_) => DbError::BadData(self.to_string()),
            Self::OutcomeUnknown(words) => DbError::ServiceUnavailable(words),
            Self::Failed(error) => error,
        }
    }
}

/// The payment provider that charges for AI credits: Stripe through Node's `BillingService`,
/// or the cloud marketplace that bills the project (`MarketplaceChargeService`).
#[async_trait]
pub trait AiCreditCharger: Send + Sync + fmt::Debug {
    /// Bills `amount_in_usd` through the project's cloud marketplace, with its next usage
    /// report (`MarketplaceChargeService.recordBalanceRecharge`, balance type AI). Who adds the
    /// credits is as with [`AiCreditCharger::charge_customer`].
    async fn record_marketplace_recharge(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
        is_automatic: bool,
    ) -> Result<BalanceRecharged, ChargeError>;

    /// Whether the customer has a payment method on file (`BillingService.hasPaymentMethods`).
    async fn has_payment_methods(&self, customer_id: Option<&str>) -> Result<bool, ChargeError>;

    /// Invoices the customer and charges the payment method
    /// (`BillingService.generateInvoiceAndChargeCustomer`). A payment provider that adds the
    /// credits itself says so; after any other the caller adds them.
    async fn charge_customer(
        &self,
        charge: &CustomerCharge,
    ) -> Result<BalanceRecharged, ChargeError>;
}

/// The recharge lock and the memory of a failed automatic charge, in Valkey
/// (`BalanceRechargeGuard`).
#[derive(Clone)]
pub struct RechargeGuard {
    cache: Option<Arc<dyn CacheBackend>>,
    lock: Option<Arc<dyn DistributedLock>>,
    lock_timeout: Duration,
    acquire_timeout: Duration,
}

impl fmt::Debug for RechargeGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RechargeGuard")
            .field("on_valkey", &self.lock.is_some())
            .field("lock_timeout", &self.lock_timeout)
            .field("acquire_timeout", &self.acquire_timeout)
            .finish()
    }
}

impl RechargeGuard {
    /// The lock and the failure memory in `cache` (Valkey on the server: the same keys for
    /// every replica and for Node's servers).
    pub fn new(cache: Arc<dyn CacheBackend>, lock: Arc<dyn DistributedLock>) -> Self {
        Self {
            cache: Some(cache),
            lock: Some(lock),
            lock_timeout: RECHARGE_LOCK_TIMEOUT,
            acquire_timeout: RECHARGE_LOCK_ACQUIRE_TIMEOUT,
        }
    }

    /// Neither: no lock can be taken, and no failure is remembered.
    pub fn without_valkey() -> Self {
        Self {
            cache: None,
            lock: None,
            lock_timeout: RECHARGE_LOCK_TIMEOUT,
            acquire_timeout: RECHARGE_LOCK_ACQUIRE_TIMEOUT,
        }
    }

    /// Sets the initial lease TTL for the recharge lock (and its 80% background renewal cadence).
    pub fn with_lock_timeout(mut self, timeout: Duration) -> Self {
        self.lock_timeout = timeout;
        self
    }

    /// Waits at most `timeout` for a recharge already under way.
    pub fn with_acquire_timeout(mut self, timeout: Duration) -> Self {
        self.acquire_timeout = timeout;
        self
    }

    /// Returns the underlying cache backend when connected (for failure-notice throttling).
    pub(crate) fn cache(&self) -> Option<&Arc<dyn CacheBackend>> {
        self.cache.as_ref()
    }

    /// The lock's key, as redis-semaphore's `Mutex` names it.
    pub fn lock_key(project_id: Uuid) -> String {
        format!("mutex:{AI_RECHARGE_LOCK_NAMESPACE}-{project_id}")
    }

    /// The failure memory's key, as `GlobalCache` names it.
    pub fn failure_key(project_id: Uuid) -> String {
        format!("{AI_AUTO_RECHARGE_FAILED_NAMESPACE}-{project_id}")
    }

    /// Takes the project's recharge lock with background lease renewal (matching Node's
    /// `redis-semaphore` refresh timer at 80% of `lock_timeout`), waiting for one under way;
    /// returns `None` when it cannot be taken (`takeLock`).
    pub async fn take_renewable_lock(&self, project_id: Uuid) -> Option<RenewableLockGuard> {
        let Some(lock) = &self.lock else {
            tracing::error!(%project_id, "AI credits: could not take the recharge lock: the shared cache is not connected.");
            return None;
        };
        let key = Self::lock_key(project_id);
        match RenewableLockGuard::acquire_with_retry(
            Arc::clone(lock),
            &key,
            self.lock_timeout,
            self.acquire_timeout,
            RenewableLockOptions::default(),
        )
        .await
        {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => {
                tracing::error!(%project_id, "AI credits: could not take the recharge lock: another recharge held it past the wait.");
                None
            }
            Err(error) => {
                tracing::error!(%project_id, %error, "AI credits: could not take the recharge lock.");
                None
            }
        }
    }

    /// Stops background renewal and gives the renewable recharge lock back (`releaseLock`);
    /// never fails.
    pub async fn release_renewable_lock(&self, guard: Option<RenewableLockGuard>) {
        let Some(guard) = guard else {
            return;
        };
        let key = guard
            .lease()
            .map(|lease| lease.key.clone())
            .unwrap_or_default();
        if let Err(error) = guard.release().await {
            tracing::error!(key = %key, %error, "AI credits: could not release the recharge lock.");
        }
    }

    /// Takes the project's recharge lock, waiting for one under way; `None` when it cannot be
    /// taken (`takeLock`).
    pub async fn take_lock(&self, project_id: Uuid) -> Option<LockLease> {
        let Some(lock) = &self.lock else {
            tracing::error!(%project_id, "AI credits: could not take the recharge lock: the shared cache is not connected.");
            return None;
        };
        let key = Self::lock_key(project_id);
        let deadline = tokio::time::Instant::now() + self.acquire_timeout;
        loop {
            match lock.acquire(&key, self.lock_timeout).await {
                Ok(Some(lease)) => return Some(lease),
                Ok(None) if tokio::time::Instant::now() < deadline => {
                    let wait = rand::thread_rng().gen_range(50..=100);
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                }
                Ok(None) => {
                    tracing::error!(%project_id, "AI credits: could not take the recharge lock: another recharge held it past the wait.");
                    return None;
                }
                Err(error) => {
                    tracing::error!(%project_id, %error, "AI credits: could not take the recharge lock.");
                    return None;
                }
            }
        }
    }

    /// Gives the lock back (`releaseLock`); never fails.
    pub async fn release_lock(&self, lease: Option<LockLease>) {
        let (Some(lock), Some(lease)) = (&self.lock, lease) else {
            return;
        };
        if let Err(error) = lock.release(&lease).await {
            tracing::error!(key = %lease.key, %error, "AI credits: could not release the recharge lock.");
        }
    }

    /// Whether an automatic charge of the project failed within the hour (`hasRecentFailure`).
    pub async fn has_recent_failure(&self, project_id: Uuid) -> bool {
        let Some(cache) = &self.cache else {
            return false;
        };
        match cache.get(&Self::failure_key(project_id)).await {
            Ok(failed_at) => failed_at.is_some_and(|at| !at.is_empty()),
            Err(error) => {
                tracing::error!(%project_id, %error, "AI credits: could not read whether Auto Recharge failed recently.");
                false
            }
        }
    }

    /// Remembers that an automatic charge failed, for an hour (`rememberFailure`).
    pub async fn remember_failure(&self, project_id: Uuid) {
        let Some(cache) = &self.cache else {
            return;
        };
        let now = to_iso_string(Utc::now());
        if let Err(error) = cache
            .set(
                &Self::failure_key(project_id),
                now,
                AUTO_RECHARGE_RETRY_AFTER,
            )
            .await
        {
            tracing::error!(%project_id, %error, "AI credits: could not record that Auto Recharge failed.");
        }
    }

    /// Forgets it: the card works (`forgetFailure`).
    pub async fn forget_failure(&self, project_id: Uuid) {
        let Some(cache) = &self.cache else {
            return;
        };
        if let Err(error) = cache.delete(&Self::failure_key(project_id)).await {
            tracing::error!(%project_id, %error, "AI credits: could not clear the Auto Recharge failure.");
        }
    }
}

/// The addresses a list names (`Email.parseList`): split on commas, semicolons and white
/// space, each once.
pub fn parse_email_list(value: Option<&str>) -> Vec<String> {
    let mut emails: Vec<String> = Vec::new();
    for part in value
        .unwrap_or_default()
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
    {
        let email = part.trim().to_lowercase();
        if !email.is_empty() && !emails.contains(&email) {
            emails.push(email);
        }
    }
    emails
}

/// AI credits (`AIBillingService`).
#[derive(Clone)]
pub struct AiBilling {
    projects: Arc<dyn ProjectAiStore>,
    guard: RechargeGuard,
    is_billing_enabled: bool,
    charger: Option<Arc<dyn AiCreditCharger>>,
    notifier: Arc<dyn AiNotificationSender>,
    operator_slack_webhook: Option<String>,
    atomic_cache: Option<Arc<dyn AtomicCacheBackend>>,
}

impl std::fmt::Debug for AiBilling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiBilling")
            .field("guard", &self.guard)
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("has_charger", &self.charger.is_some())
            .field(
                "has_operator_slack_webhook",
                &self.operator_slack_webhook.is_some(),
            )
            .field("has_atomic_cache", &self.atomic_cache.is_some())
            .finish()
    }
}

impl AiBilling {
    /// AI credits over `projects`; `is_billing_enabled` is the server's `BILLING_ENABLED`, and
    /// `charger` the payment provider recharges charge (none: they are refused).
    pub fn new(
        projects: Arc<dyn ProjectAiStore>,
        guard: RechargeGuard,
        is_billing_enabled: bool,
        charger: Option<Arc<dyn AiCreditCharger>>,
    ) -> Self {
        Self {
            projects,
            guard,
            is_billing_enabled,
            charger,
            notifier: Arc::new(NoopAiNotificationSender),
            operator_slack_webhook: None,
            atomic_cache: None,
        }
    }

    /// Installs an [`AiNotificationSender`] for owner recharge/failure emails and operator
    /// Slack notices (`NotificationSlackWebhookOnSubscriptionUpdate`).
    pub fn with_notifier(mut self, notifier: Arc<dyn AiNotificationSender>) -> Self {
        self.notifier = notifier;
        self
    }

    /// Configures the operator Slack webhook URL (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`)
    /// posted after every AI credit refill (manual or automatic).
    pub fn with_operator_slack_webhook(mut self, webhook_url: Option<String>) -> Self {
        self.operator_slack_webhook = webhook_url
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty());
        self
    }

    /// Installs an [`AtomicCacheBackend`] used by the 24-hour billing failure notice throttle
    /// (`BillingFailureNoticeThrottle`). When unset, Valkey is detected automatically from
    /// [`RechargeGuard`], failing open if unavailable.
    pub fn with_atomic_cache(mut self, atomic_cache: Arc<dyn AtomicCacheBackend>) -> Self {
        self.atomic_cache = Some(atomic_cache);
        self
    }

    /// Whether AI is billed where this server runs.
    pub fn is_billing_enabled(&self) -> bool {
        self.is_billing_enabled
    }

    /// Whether Auto Recharge of the project can run (`getAutoRechargeState`).
    pub async fn auto_recharge_state(
        &self,
        project_id: Uuid,
        project: &ProjectAiRow,
    ) -> AutoRechargeState {
        if !auto_recharge_settings(project, None).is_set_up {
            return AutoRechargeState::Off;
        }
        if self.guard.has_recent_failure(project_id).await {
            return AutoRechargeState::Failed;
        }
        AutoRechargeState::Ready
    }

    /// Charges `amount_in_usd` for AI credits by hand, under the recharge lock (taken if it can
    /// be: a recharge by hand proceeds without it); the balance after (`rechargeBalance`).
    pub async fn recharge_balance(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
    ) -> Result<i64, DbError> {
        if !self.is_billing_enabled {
            return Err(DbError::BadData(BILLING_NOT_ENABLED_MESSAGE.to_string()));
        }
        let lock_guard = self.guard.take_renewable_lock(project_id).await;
        let charged = self
            .charge_and_credit(project_id, amount_in_usd, false, true)
            .await;
        self.guard.release_renewable_lock(lock_guard).await;
        charged
    }

    /// Auto Recharge (`rechargeIfBalanceIsLow`): when it is set up - or `change` sets it up -
    /// and the credits are below the balance it recharges at, charges what it adds, once
    /// across servers; the balance after. With `change`, the recharge is the saver's.
    pub async fn recharge_if_balance_is_low(
        &self,
        project_id: Uuid,
        change: Option<&AutoRechargeChange>,
    ) -> Result<i64, DbError> {
        if !self.is_billing_enabled {
            return Ok(0);
        }
        let Some(first_look) = self.projects.project_ai_row(project_id).await? else {
            return Ok(0);
        };
        if let Some(balance) = self
            .no_recharge_needed(project_id, &first_look, change)
            .await
        {
            return Ok(balance);
        }
        let Some(lock_guard) = self.guard.take_renewable_lock(project_id).await else {
            tracing::error!(%project_id, "AI credits: Auto Recharge did not run: the recharge lock could not be taken, and without it two servers could each charge the card.");
            return Ok(first_look.ai_current_balance_in_usd_cents);
        };
        let recharged = self.recharge_under_lock(project_id, change).await;
        self.guard.release_renewable_lock(Some(lock_guard)).await;
        recharged
    }

    /// The balance, when the project needs no recharge now: not set up, above the balance it
    /// recharges at, or within the hour after a failed charge.
    async fn no_recharge_needed(
        &self,
        project_id: Uuid,
        project: &ProjectAiRow,
        change: Option<&AutoRechargeChange>,
    ) -> Option<i64> {
        let waits = || async {
            !change.is_some_and(|change| change.ignore_recent_failure)
                && self.guard.has_recent_failure(project_id).await
        };
        (!needs_recharge(project, change) || waits().await)
            .then_some(project.ai_current_balance_in_usd_cents)
    }

    async fn recharge_under_lock(
        &self,
        project_id: Uuid,
        change: Option<&AutoRechargeChange>,
    ) -> Result<i64, DbError> {
        // Another server may have recharged while this one waited for the lock.
        let Some(project) = self.projects.project_ai_row(project_id).await? else {
            return Ok(0);
        };
        if let Some(balance) = self.no_recharge_needed(project_id, &project, change).await {
            return Ok(balance);
        }
        let amount_in_usd = auto_recharge_settings(&project, change).recharge_by_in_usd;
        self.charge_and_credit(project_id, amount_in_usd as f64, change.is_none(), false)
            .await
    }

    /// Tells project owners that Auto Recharge could not charge AI credits (at most once per
    /// 24h per project, failing open when the shared cache is unavailable), and sets
    /// `failedAiBalanceChargeNotificationSentToOwners = true` only when emailing.
    async fn tell_owners_auto_recharge_failed(
        &self,
        project_id: Uuid,
        project: &ProjectBillingDetails,
        body: String,
    ) {
        let should_tell = should_send_ai_credit_recharge_failed_notice(
            project_id,
            self.atomic_cache.as_ref(),
            self.guard.cache(),
        )
        .await;
        if !should_tell {
            return;
        }
        if let Err(error) = self
            .projects
            .mark_failed_ai_balance_charge_notified(project_id)
            .await
        {
            tracing::error!(
                %project_id,
                %error,
                "AI credits: could not set failedAiBalanceChargeNotificationSentToOwners."
            );
        }
        let recipients = match self.projects.project_owner_recipients(project_id).await {
            Ok(recipients) => recipients,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI credits: could not read project owners for failed auto-recharge email."
                );
                Vec::new()
            }
        };
        let email = OwnerEmailMessage {
            project_id,
            recipients,
            subject: AiAutoRechargeFailedOwnerNotice::subject(project.name.as_deref()),
            body,
            is_html: false,
        };
        if let Err(error) = self.notifier.send_owner_email(email).await {
            tracing::error!(
                %project_id,
                %error,
                "AI credits: could not send failed auto-recharge owner email."
            );
        }
    }

    /// Charges the project's payment method and adds the credits (`chargeAndCredit`), which the
    /// payment provider may have done itself; the balance after. Nobody waits for one that
    /// `is_automatic`; one that `is_by_hand` adds an amount somebody chose.
    async fn charge_and_credit(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
        is_automatic: bool,
        is_by_hand: bool,
    ) -> Result<i64, DbError> {
        let Some(project) = self.projects.project_billing_details(project_id).await? else {
            return Ok(0);
        };
        let Some(charger) = &self.charger else {
            return Err(DbError::ServiceUnavailable(
                NO_PAYMENT_PROVIDER_MESSAGE.to_string(),
            ));
        };
        let mut owners_already_told_about_this_failure = false;
        let charged = match project
            .billing_marketplace
            .as_deref()
            .filter(|marketplace| !marketplace.is_empty())
        {
            Some(_) => {
                let res = charger
                    .record_marketplace_recharge(project_id, amount_in_usd, is_automatic)
                    .await;
                if let Err(ref err) = res {
                    owners_already_told_about_this_failure = true;
                    let is_known = !matches!(err, ChargeError::OutcomeUnknown(_));
                    if is_automatic && is_known {
                        let bad_data = match err {
                            ChargeError::Failed(DbError::BadData(msg))
                            | ChargeError::Refused(msg) => Some(msg.as_str()),
                            _ => None,
                        };
                        self.tell_owners_auto_recharge_failed(
                            project_id,
                            &project,
                            AiAutoRechargeFailedOwnerNotice::marketplace_failure_body(
                                project.name.as_deref(),
                                bad_data,
                            ),
                        )
                        .await;
                    }
                }
                res
            }
            None => {
                let customer_id = project.payment_provider_customer_id.as_deref();
                match charger.has_payment_methods(customer_id).await {
                    Ok(true) => {
                        let charge = CustomerCharge {
                            customer_id: customer_id.map(str::to_string),
                            item: AI_BALANCE_RECHARGE_ITEM,
                            amount_in_usd,
                            send_invoice_by_email: project.send_invoices_by_email,
                            recipient_emails: parse_email_list(
                                project.finance_accounting_email.as_deref(),
                            ),
                            project_id,
                            fills_low_balance: !is_by_hand,
                        };
                        charger.charge_customer(&charge).await
                    }
                    Ok(false) => {
                        owners_already_told_about_this_failure = true;
                        if is_automatic {
                            self.tell_owners_auto_recharge_failed(
                                project_id,
                                &project,
                                AiAutoRechargeFailedOwnerNotice::no_payment_methods_body(
                                    project.name.as_deref(),
                                ),
                            )
                            .await;
                        }
                        Err(ChargeError::Failed(DbError::BadData(
                            NO_PAYMENT_METHODS_MESSAGE.to_string(),
                        )))
                    }
                    Err(error) => Err(error),
                }
            }
        };
        let charged = match charged {
            Ok(charged) => charged,
            Err(error) => {
                if is_automatic {
                    // Auto Recharge waits before it tries the card again.
                    self.guard.remember_failure(project_id).await;
                    // As long as nobody knows whether the card was charged, the owners have
                    // nothing to put right.
                    let is_known = !matches!(error, ChargeError::OutcomeUnknown(_));
                    if is_known && !owners_already_told_about_this_failure {
                        self.tell_owners_auto_recharge_failed(
                            project_id,
                            &project,
                            AiAutoRechargeFailedOwnerNotice::charge_failed_body(
                                project.name.as_deref(),
                            ),
                        )
                        .await;
                    }
                }
                tracing::error!(%project_id, %error, "AI credits: the recharge did not go through.");
                return Err(if is_automatic {
                    error.into_logged()
                } else {
                    error.for_who_asked()
                });
            }
        };
        if charged == BalanceRecharged::Charged {
            let cents = (amount_in_usd * 100.0).round() as i64;
            if let Err(error) = self.projects.credit_ai_balance(project_id, cents).await {
                tracing::error!(%project_id, amount_in_usd, %error, "AI credits: the project was charged for AI credits, and the credits could not be added.");
                return Err(error);
            }
        }
        self.guard.forget_failure(project_id).await;
        let (amount_in_usd, updated_amount) = match charged {
            BalanceRecharged::Credited {
                amount_in_cents,
                balance_in_cents,
            } => (amount_in_cents as f64 / 100.0, balance_in_cents),
            BalanceRecharged::Charged => {
                let project = self.projects.project_ai_row(project_id).await?;
                let balance = project.map_or(0, |row| row.ai_current_balance_in_usd_cents);
                (amount_in_usd, balance)
            }
        };

        // Confirmation email is sent for manual recharges only (suppressed for Auto Recharge).
        if is_by_hand {
            let recipients = match self.projects.project_owner_recipients(project_id).await {
                Ok(recipients) => recipients,
                Err(error) => {
                    tracing::error!(
                        %project_id,
                        %error,
                        "AI credits: could not read project owners for recharge confirmation email."
                    );
                    Vec::new()
                }
            };
            let email = OwnerEmailMessage {
                project_id,
                recipients,
                subject: AiBalanceRechargeOwnerNotice::subject(project.name.as_deref()),
                body: AiBalanceRechargeOwnerNotice::body(
                    project.name.as_deref(),
                    amount_in_usd,
                    updated_amount,
                    project.billing_marketplace.as_deref(),
                ),
                is_html: false,
            };
            if let Err(error) = self.notifier.send_owner_email(email).await {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI credits: could not send recharge confirmation owner email."
                );
            }
        }

        // Tell the operator's Slack channel after every refill (manual or automatic), in the
        // background so a Slack outage never fails a completed recharge.
        if let Some(webhook_url) = self.operator_slack_webhook.clone() {
            let notifier = Arc::clone(&self.notifier);
            let text = OperatorSlackNotice::ai_balance_refilled_text(
                project_id,
                &project,
                amount_in_usd,
                updated_amount as f64 / 100.0,
                is_automatic,
            );
            ou_runtime::requests::spawn(async move {
                if let Err(error) = notifier
                    .post_operator_slack(OperatorSlackMessage {
                        webhook_url,
                        text,
                        about: "AI balance refill".to_string(),
                        project_id: Some(project_id),
                    })
                    .await
                {
                    tracing::error!(
                        %project_id,
                        %error,
                        "Error sending slack message for AI balance refill"
                    );
                }
            });
        }

        Ok(updated_amount)
    }
}
