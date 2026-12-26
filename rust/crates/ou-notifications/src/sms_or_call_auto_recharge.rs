//! Recharging a project's balance for SMS, calls, WhatsApp and Telegram, as Node's
//! `NotificationService` did it: by Auto Recharge (#15626), by hand, and as somebody saves Auto
//! Recharge while the balance is low (#17139).
//!
//! Every message paid from the balance asks Auto Recharge first, through the gate of
//! [`crate::project_messaging`]: when it is set up and the balance is below the balance it
//! recharges at, the project is charged what it adds, and the balance is credited with it before
//! the message is paid from it.
//!
//! - **Once per low balance**, however many messages ask at once, on every server. A recharge
//!   takes the recharge lock first (`mutex:NotificationService.recharge-<projectId>` in the
//!   shared cache: held 30 seconds and renewed while held, waited for 30 seconds), and looks at
//!   the balance again once it holds it. So the messages that waited find the balance the first
//!   one added, and charge nothing. Without the lock nothing is charged - two servers could each
//!   charge the card - and the message goes out on the balance there is, if that pays for it.
//! - **The charge.** A project a cloud marketplace bills has the recharge billed there, with
//!   the marketplace's next usage report. Any other project needs a payment method, and is
//!   invoiced "SMS or Call Balance Recharge" on it, the invoice emailed as the project asks. The
//!   balance is credited in one statement, which re-arms the owners' balance notices, and the
//!   operator's Slack channel hears of the refill. A payment provider that keeps what it charged
//!   for credits the balance itself, exactly once (#18233).
//! - **A charge that fails** is remembered for an hour
//!   (`sms-or-call-auto-recharge-failed-<projectId>`, which Project Settings reads as Auto
//!   Recharge's state), so the messages sent meanwhile do not each try the card again. The
//!   project's owners are told what to put right at most once a day
//!   (`billing-failure-notice-<projectId>-sms-and-call-recharge-failed`; told anyway when the
//!   shared cache cannot say), and `failedCallAndSMSBalanceChargeNotificationSentToOwners` is
//!   set when they are. A charge whose answer did not come makes Auto Recharge wait too, and the
//!   owners are told nothing: it may have gone through.
//! - **A recharge somebody asks for** takes the same lock, so that a message that finds the
//!   balance low meanwhile waits for it and charges nothing. One that fails is told to whoever
//!   asked, with where to change the card, and to nobody else. One by hand that went through is
//!   told to the owners: for most projects that email is the only sign that the card was charged.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_billing::{
    cloud_marketplace_display_name, BalanceRecharge, BalanceRecharged, BillingError,
    BillingProvider, InvoiceCharge, InvoiceEmailOptions, MarketplaceBalanceRecharge,
    MarketplaceBalanceType,
};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, DistributedLock, RenewableLockGuard, RenewableLockOptions,
};
use ou_db_pg::project_people::owners;
use ou_db_pg::{DbError, PgService};
use ou_markdown::escape_markdown_value;
use serde_json::{json, Map};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use crate::email_log::EmailAbout;
use crate::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;
use crate::handlebars::escape_html;
use crate::project_messaging::AutoRechargeHandler;
use crate::slack::{markdown_to_slack_mrkdwn, SlackClient};

/// The recharge lock's namespace (`SMS_OR_CALL_RECHARGE_LOCK_NAMESPACE`): every recharge of the
/// balance takes the same lock, whoever asked for it.
pub const SMS_OR_CALL_RECHARGE_LOCK_NAMESPACE: &str = "NotificationService.recharge";

/// Where a failed automatic charge is remembered (`SMS_OR_CALL_AUTO_RECHARGE_FAILED_NAMESPACE`).
pub const SMS_OR_CALL_AUTO_RECHARGE_FAILED_NAMESPACE: &str = "sms-or-call-auto-recharge-failed";

/// How long Auto Recharge waits after a failed charge before it tries the card again
/// (`SMS_OR_CALL_AUTO_RECHARGE_RETRY_AFTER_IN_SECONDS`).
pub const AUTO_RECHARGE_RETRY_AFTER: Duration = Duration::from_secs(60 * 60);

/// How long the recharge lock is held before it must be renewed (`RECHARGE_LOCK_TIMEOUT_IN_MS`).
pub const RECHARGE_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a recharge waits for one already under way (`RECHARGE_LOCK_ACQUIRE_TIMEOUT_IN_MS`).
pub const RECHARGE_LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// The invoice item a card recharge is billed as.
pub const SMS_OR_CALL_BALANCE_RECHARGE_ITEM: &str = "SMS or Call Balance Recharge";

/// Why a project without a payment method is not charged.
pub const NO_PAYMENT_METHODS_MESSAGE: &str = "No payment methods found for the project. Please add a payment method in Project Settings to continue.";

/// The namespace of the owners' notice window (`BILLING_FAILURE_NOTICE_NAMESPACE`).
const BILLING_FAILURE_NOTICE_NAMESPACE: &str = "billing-failure-notice";

/// `BillingFailureNoticeKind.SmsAndCallRechargeFailed`.
const SMS_AND_CALL_RECHARGE_FAILED_KIND: &str = "sms-and-call-recharge-failed";

/// How often the owners are told at most: once a day.
const BILLING_FAILURE_NOTICE_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

/// The balance as the recharge reads it, and what Auto Recharge is set to.
const AUTO_RECHARGE_ROW: &str = r#"SELECT COALESCE("smsOrCallCurrentBalanceInUSDCents", 0) AS "balance",
       COALESCE("enableAutoRechargeSmsOrCallBalance", FALSE) AS "isEnabled",
       COALESCE("autoRechargeSmsOrCallByBalanceInUSD", 0) AS "rechargeBy",
       COALESCE("autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD", 0) AS "rechargeAt"
  FROM "Project"
 WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// What the charge is made with, and what the owners and the operator are told of.
const BILLING_ROW: &str = r#"SELECT "name", "paymentProviderCustomerId", "billingMarketplace",
       COALESCE("sendInvoicesByEmail", FALSE) AS "sendInvoicesByEmail",
       "financeAccountingEmail", "createdOwnerName", "createdOwnerEmail"
  FROM "Project"
 WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// The recharge, credited once the card is charged (`creditSmsOrCallBalanceInUSDCents`): added
/// in one statement to whatever the balance is now, the owners' notices re-armed with it, and
/// what the balance became answered.
const CREDIT_BALANCE: &str = r#"WITH "updated" AS (
    UPDATE "Project"
       SET "smsOrCallCurrentBalanceInUSDCents" = COALESCE("smsOrCallCurrentBalanceInUSDCents", 0) + $2,
           "lowCallAndSMSBalanceNotificationSentToOwners" = FALSE,
           "failedCallAndSMSBalanceChargeNotificationSentToOwners" = FALSE,
           "notEnabledSmsOrCallNotificationSentToOwners" = FALSE,
           "updatedAt" = CURRENT_TIMESTAMP
     WHERE "_id" = $1
 RETURNING "smsOrCallCurrentBalanceInUSDCents"
) SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "updated""#;

/// Adds `amount_in_usd_cents` to the project's SMS and call balance on `connection`; the balance
/// afterwards, `None` without the project. A payment provider that adds what it charged does it
/// with this, in the transaction that says the recharge is added.
pub async fn add_sms_or_call_balance(
    connection: &mut PgConnection,
    project_id: Uuid,
    amount_in_usd_cents: i64,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(CREDIT_BALANCE)
        .bind(project_id)
        .bind(amount_in_usd_cents)
        .fetch_optional(connection)
        .await
}

/// The owners were told a charge failed.
const MARK_OWNERS_TOLD: &str = r#"UPDATE "Project"
   SET "failedCallAndSMSBalanceChargeNotificationSentToOwners" = TRUE,
       "version" = "version" + 1,
       "updatedAt" = CURRENT_TIMESTAMP
 WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// What Auto Recharge of the balance is set to (`getAutoRechargeSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoRechargeSettings {
    /// Whether it is turned on (`enableAutoRechargeSmsOrCallBalance`).
    pub is_enabled: bool,
    /// What it adds, in US dollars (`autoRechargeSmsOrCallByBalanceInUSD`).
    pub recharge_by_in_usd: i32,
    /// The balance it adds at, in US dollars (`autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD`).
    pub when_balance_falls_to_in_usd: i32,
}

impl AutoRechargeSettings {
    /// On, with an amount to add and a balance to add it at: otherwise it counts as off.
    pub fn is_set_up(&self) -> bool {
        self.is_enabled && self.recharge_by_in_usd > 0 && self.when_balance_falls_to_in_usd > 0
    }

    /// Set up, and `balance_in_usd_cents` below the balance it recharges at (`needsRecharge`):
    /// strictly below, so a balance at it is not recharged.
    pub fn needs_recharge(&self, balance_in_usd_cents: i32) -> bool {
        self.is_set_up()
            && i64::from(balance_in_usd_cents) < i64::from(self.when_balance_falls_to_in_usd) * 100
    }
}

/// Auto Recharge as somebody saves it, turned on and not written yet
/// (`SmsOrCallAutoRechargeChange`). What is not given stays as the project has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AutoRechargeChange {
    /// What it adds, in US dollars.
    pub recharge_by_in_usd: Option<i32>,
    /// The balance it adds at, in US dollars.
    pub when_balance_falls_to_in_usd: Option<i32>,
}

/// Who a charge is made for, and so who is told of one that fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AskedBy {
    /// A message that found the balance low. Nobody pressed anything: the owners are told what
    /// to put right, and Auto Recharge waits before it tries the card again.
    Message,
    /// Somebody who saves Auto Recharge while the balance is low, and reads what failed there.
    SavingAutoRecharge,
    /// Somebody who adds an amount of their own by hand, and reads what failed there.
    Hand,
}

/// Why the balance was not recharged.
#[derive(Debug, thiserror::Error)]
pub enum AutoRechargeError {
    /// The payment provider, or the cloud marketplace, refused the charge.
    #[error("{0}")]
    Charge(#[from] BillingError),
    /// The project has no payment method to charge.
    #[error("{NO_PAYMENT_METHODS_MESSAGE}")]
    NoPaymentMethods,
    /// The project could not be read, or its balance credited.
    #[error("{0}")]
    Database(#[from] sqlx::Error),
    /// There is no such project: nothing was charged.
    #[error("Project not found")]
    NoProject,
    /// The project was charged and is gone: nothing was credited.
    #[error("Project {0} is not on this server any more, so the balance was not added.")]
    ProjectGone(Uuid),
}

/// What somebody who asked for the recharge is told (`toPaymentRefusalForWhoAsked`): a refused
/// payment in the provider's words, with where to change the card.
impl From<AutoRechargeError> for DbError {
    fn from(error: AutoRechargeError) -> Self {
        match error {
            AutoRechargeError::Charge(error) => {
                let error = error.for_who_asked();
                let (status, words) = error.node_answer();
                let words = words.map_or_else(|| error.to_string(), str::to_string);
                match status {
                    400 => Self::BadData(words),
                    402 => Self::PaymentRequired(words),
                    503 => Self::ServiceUnavailable(words),
                    _ => Self::Database(words),
                }
            }
            AutoRechargeError::NoPaymentMethods | AutoRechargeError::NoProject => {
                Self::BadData(error.to_string())
            }
            AutoRechargeError::Database(_) | AutoRechargeError::ProjectGone(_) => {
                Self::Database(error.to_string())
            }
        }
    }
}

/// The project's balance and Auto Recharge, as a recharge reads them.
#[derive(Debug, Clone, Copy)]
struct AutoRechargeRow {
    balance_in_usd_cents: i32,
    settings: AutoRechargeSettings,
}

/// What a charge is made with, and what is told of it.
#[derive(Debug, Clone, Default)]
struct BillingRow {
    name: Option<String>,
    payment_provider_customer_id: Option<String>,
    billing_marketplace: Option<String>,
    send_invoices_by_email: bool,
    finance_accounting_email: Option<String>,
    created_owner_name: Option<String>,
    created_owner_email: Option<String>,
}

impl BillingRow {
    /// The project's name, as the owners' emails write it (`project.name || ""`).
    fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    /// The cloud marketplace that bills the project, when one does.
    fn marketplace(&self) -> Option<&str> {
        self.billing_marketplace
            .as_deref()
            .filter(|marketplace| !marketplace.is_empty())
    }
}

/// Auto Recharge of a project's SMS and call balance (`NotificationService`'s), charging through
/// the server's payment provider.
#[derive(Clone)]
pub struct SmsOrCallAutoRecharge {
    pool: PgPool,
    service: Arc<PgService>,
    provider: Arc<dyn BillingProvider>,
    cache: Arc<dyn CacheBackend>,
    lock: Arc<dyn DistributedLock>,
    notices: Arc<dyn AtomicCacheBackend>,
    mail: Option<Arc<MailService>>,
    operator_slack: Option<(Arc<SlackClient>, String)>,
    lock_timeout: Duration,
    acquire_timeout: Duration,
}

impl fmt::Debug for SmsOrCallAutoRecharge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsOrCallAutoRecharge")
            .field("has_mail", &self.mail.is_some())
            .field("has_operator_slack", &self.operator_slack.is_some())
            .field("lock_timeout", &self.lock_timeout)
            .field("acquire_timeout", &self.acquire_timeout)
            .finish_non_exhaustive()
    }
}

impl SmsOrCallAutoRecharge {
    /// Auto Recharge of the projects in `pool` (their owners read through `service`), charged
    /// through `provider`. The recharge lock is taken from `lock`, a failed charge remembered in
    /// `cache`, and the owners' notice window kept in `notices`: the shared cache, so every
    /// server - and every Node server sharing it - takes the same lock.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        provider: Arc<dyn BillingProvider>,
        cache: Arc<dyn CacheBackend>,
        lock: Arc<dyn DistributedLock>,
        notices: Arc<dyn AtomicCacheBackend>,
    ) -> Self {
        Self {
            pool,
            service,
            provider,
            cache,
            lock,
            notices,
            mail: None,
            operator_slack: None,
            lock_timeout: RECHARGE_LOCK_TIMEOUT,
            acquire_timeout: RECHARGE_LOCK_ACQUIRE_TIMEOUT,
        }
    }

    /// The owners told by `mail` when a charge fails.
    #[must_use]
    pub fn with_owner_mail(mut self, mail: Arc<MailService>) -> Self {
        self.mail = Some(mail);
        self
    }

    /// The operator's Slack channel (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`), told
    /// through `client` of every refill; none when `webhook_url` is.
    #[must_use]
    pub fn with_operator_slack(
        mut self,
        client: Arc<SlackClient>,
        webhook_url: Option<String>,
    ) -> Self {
        self.operator_slack = webhook_url
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty())
            .map(|url| (client, url));
        self
    }

    /// Holds the recharge lock `lock_timeout` before renewing it, and waits at most
    /// `acquire_timeout` for one under way.
    #[must_use]
    pub fn with_lock_timeouts(mut self, lock_timeout: Duration, acquire_timeout: Duration) -> Self {
        self.lock_timeout = lock_timeout;
        self.acquire_timeout = acquire_timeout;
        self
    }

    /// The recharge lock's key, as redis-semaphore's `Mutex` names it.
    pub fn lock_key(project_id: Uuid) -> String {
        format!("mutex:{SMS_OR_CALL_RECHARGE_LOCK_NAMESPACE}-{project_id}")
    }

    /// Where a failed charge is remembered, as `GlobalCache` names it.
    pub fn failure_key(project_id: Uuid) -> String {
        format!("{SMS_OR_CALL_AUTO_RECHARGE_FAILED_NAMESPACE}-{project_id}")
    }

    /// The owners' notice window, as `BillingFailureNoticeThrottle` names it.
    pub fn owner_notice_key(project_id: Uuid) -> String {
        format!(
            "{BILLING_FAILURE_NOTICE_NAMESPACE}-{project_id}-{SMS_AND_CALL_RECHARGE_FAILED_KIND}"
        )
    }

    /// A recharge somebody asked for by hand (`rechargeBalance`): charges the project
    /// `amount_in_usd`, credits the balance with it, and tells the owners. Answers the balance
    /// afterwards.
    ///
    /// Without the recharge lock (the shared cache is away) it goes on: whoever asked is told
    /// whether it worked.
    pub async fn recharge_balance(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
    ) -> Result<i32, DbError> {
        let lock = self.take_lock(project_id).await;
        let recharged = self
            .charge_and_credit(project_id, amount_in_usd, AskedBy::Hand)
            .await;
        if let Some(lock) = lock {
            self.release_lock(project_id, lock).await;
        }
        let (project, balance_in_usd_cents) = recharged?;
        self.tell_owners_of_recharge(project_id, &project, amount_in_usd, balance_in_usd_cents);
        Ok(balance_in_usd_cents)
    }

    /// The recharge somebody saving Auto Recharge makes when the balance is below what `change`
    /// recharges it at (`rechargeIfBalanceIsLow` with a change, #11090): at once, whatever
    /// failed before. Answers the balance afterwards; an error refuses the save.
    pub async fn recharge_as_saved(
        &self,
        project_id: Uuid,
        change: &AutoRechargeChange,
    ) -> Result<i32, DbError> {
        Ok(self.recharge_when_low(project_id, Some(change)).await?)
    }

    /// `rechargeIfBalanceIsLow`: the balance afterwards, which the message is paid from.
    async fn recharge_when_low(
        &self,
        project_id: Uuid,
        change: Option<&AutoRechargeChange>,
    ) -> Result<i32, AutoRechargeError> {
        // A first look without the lock: most messages end here, with no charge.
        let Some(first_look) = self.auto_recharge_row(project_id, change).await? else {
            return Ok(0);
        };
        if self.waits(project_id, &first_look, change).await {
            return Ok(first_look.balance_in_usd_cents);
        }
        let Some(lock) = self.take_lock(project_id).await else {
            tracing::error!(
                %project_id,
                "SMS and call balance: Auto Recharge of project {project_id} did not run: the recharge lock could not be taken, and without it two servers could each charge the card. Messages the balance still pays for go out; the next message tries the recharge again."
            );
            return Ok(first_look.balance_in_usd_cents);
        };
        let recharged = self.recharge_under_lock(project_id, change).await;
        self.release_lock(project_id, lock).await;
        recharged
    }

    /// Again, holding the lock: a recharge that finished while this one waited has added its
    /// balance, and a failure meanwhile starts the wait.
    async fn recharge_under_lock(
        &self,
        project_id: Uuid,
        change: Option<&AutoRechargeChange>,
    ) -> Result<i32, AutoRechargeError> {
        let Some(project) = self.auto_recharge_row(project_id, change).await? else {
            return Ok(0);
        };
        if self.waits(project_id, &project, change).await {
            return Ok(project.balance_in_usd_cents);
        }
        let asked_by = change.map_or(AskedBy::Message, |_| AskedBy::SavingAutoRecharge);
        let amount_in_usd = f64::from(project.settings.recharge_by_in_usd);
        let (_, balance) = self
            .charge_and_credit(project_id, amount_in_usd, asked_by)
            .await?;
        Ok(balance)
    }

    /// Whether the project needs no recharge now: Auto Recharge is not set up, the balance is
    /// not below the balance it recharges at, or a charge failed within the hour. Somebody who
    /// saves it tries the card on purpose, whatever failed before.
    async fn waits(
        &self,
        project_id: Uuid,
        project: &AutoRechargeRow,
        change: Option<&AutoRechargeChange>,
    ) -> bool {
        !project
            .settings
            .needs_recharge(project.balance_in_usd_cents)
            || (change.is_none() && self.has_recent_failure(project_id).await)
    }

    /// The balance, and Auto Recharge as the project has it, or as `change` saves it.
    async fn auto_recharge_row(
        &self,
        project_id: Uuid,
        change: Option<&AutoRechargeChange>,
    ) -> Result<Option<AutoRechargeRow>, sqlx::Error> {
        let Some(row) = sqlx::query(AUTO_RECHARGE_ROW)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let mut settings = AutoRechargeSettings {
            is_enabled: row.try_get("isEnabled")?,
            recharge_by_in_usd: row.try_get("rechargeBy")?,
            when_balance_falls_to_in_usd: row.try_get("rechargeAt")?,
        };
        if let Some(change) = change {
            settings.is_enabled = true;
            if let Some(amount) = change.recharge_by_in_usd {
                settings.recharge_by_in_usd = amount;
            }
            if let Some(balance) = change.when_balance_falls_to_in_usd {
                settings.when_balance_falls_to_in_usd = balance;
            }
        }
        Ok(Some(AutoRechargeRow {
            balance_in_usd_cents: row.try_get("balance")?,
            settings,
        }))
    }

    async fn billing_row(&self, project_id: Uuid) -> Result<Option<BillingRow>, sqlx::Error> {
        let Some(row) = sqlx::query(BILLING_ROW)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(BillingRow {
            name: row.try_get("name")?,
            payment_provider_customer_id: row.try_get("paymentProviderCustomerId")?,
            billing_marketplace: row.try_get("billingMarketplace")?,
            send_invoices_by_email: row.try_get("sendInvoicesByEmail")?,
            finance_accounting_email: row.try_get("financeAccountingEmail")?,
            created_owner_name: row.try_get("createdOwnerName")?,
            created_owner_email: row.try_get("createdOwnerEmail")?,
        }))
    }

    /// Charges the project `amount_in_usd`, and credits the balance with it (`chargeAndCredit`):
    /// the project, and its balance afterwards. The caller holds the recharge lock, or tried to.
    async fn charge_and_credit(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
        asked_by: AskedBy,
    ) -> Result<(BillingRow, i32), AutoRechargeError> {
        let project = self
            .billing_row(project_id)
            .await?
            .ok_or(AutoRechargeError::NoProject)?;
        let charged = match self
            .charge(project_id, &project, amount_in_usd, asked_by)
            .await
        {
            Ok(charged) => charged,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "SMS and call balance: project {project_id} could not be charged."
                );
                return Err(error);
            }
        };
        let (amount_in_usd, updated) = match charged {
            BalanceRecharged::Credited {
                amount_in_cents,
                balance_in_cents,
            } => (
                amount_in_cents as f64 / 100.0,
                i32::try_from(balance_in_cents).unwrap_or(i32::MAX),
            ),
            BalanceRecharged::Charged => {
                let credited = self.credit(project_id, amount_in_usd).await;
                (amount_in_usd, credited?)
            }
        };
        // The card works: Auto Recharge need not wait any more.
        self.forget_failure(project_id).await;
        self.tell_operator_of_refill(project_id, &project, amount_in_usd, updated, asked_by);
        Ok((project, updated))
    }

    /// Credits the balance with what the project was charged: added to whatever it is now; one
    /// too large for it is refused by PostgreSQL.
    async fn credit(&self, project_id: Uuid, amount_in_usd: f64) -> Result<i32, AutoRechargeError> {
        let add = async {
            let mut connection = self.pool.acquire().await?;
            let cents = (amount_in_usd * 100.0).round() as i64;
            let balance = add_sms_or_call_balance(&mut connection, project_id, cents).await?;
            balance.ok_or(AutoRechargeError::ProjectGone(project_id))
        };
        let credited = add.await;
        if let Err(error) = &credited {
            tracing::error!(%project_id, "SMS and call balance: project {project_id} was charged {amount_in_usd} USD for SMS and call balance, and the balance could not be added: {error}");
        }
        credited
    }

    /// The charge itself, through the cloud marketplace that bills the project or else on its
    /// payment method. One that fails while nobody waits for it is remembered, and the owners are
    /// told what to put right.
    async fn charge(
        &self,
        project_id: Uuid,
        project: &BillingRow,
        amount_in_usd: f64,
        asked_by: AskedBy,
    ) -> Result<BalanceRecharged, AutoRechargeError> {
        let charged = if project.marketplace().is_some() {
            // There is no card: the top-up is billed there with its next usage report, while the
            // purchase is active there.
            self.provider
                .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                    project_id: &project_id.to_string(),
                    balance_type: MarketplaceBalanceType::SmsOrCall,
                    amount_in_usd,
                    is_automatic: asked_by == AskedBy::Message,
                })
                .await
                .map(|_| BalanceRecharged::Charged)
                .map_err(AutoRechargeError::from)
        } else {
            self.charge_card(project_id, project, amount_in_usd, asked_by)
                .await
        };
        if let (Err(error), AskedBy::Message) = (&charged, asked_by) {
            // Auto Recharge waits before it tries the card again, so the messages sent while
            // the balance is low do not each try it once more.
            self.remember_failure(project_id).await;
            // As long as nobody knows whether the card was charged, the owners have nothing to
            // put right.
            let is_known = !matches!(
                error,
                AutoRechargeError::Charge(BillingError::PaymentOutcomeUnknown(_))
            );
            if is_known {
                self.tell_owners_auto_recharge_failed(
                    project_id,
                    project,
                    &auto_recharge_failed_text(project, error),
                )
                .await;
            }
        }
        charged
    }

    /// Invoices "SMS or Call Balance Recharge" and charges it to the project's payment method,
    /// the invoice emailed to the finance addresses when the project asks for its invoices.
    async fn charge_card(
        &self,
        project_id: Uuid,
        project: &BillingRow,
        amount_in_usd: f64,
        asked_by: AskedBy,
    ) -> Result<BalanceRecharged, AutoRechargeError> {
        let Some(customer_id) = customer_id(project) else {
            return Err(AutoRechargeError::NoPaymentMethods);
        };
        if !self.provider.has_payment_methods(customer_id).await? {
            return Err(AutoRechargeError::NoPaymentMethods);
        }
        let recipients = parse_email_list(project.finance_accounting_email.as_deref());
        let recipients: Vec<&str> = recipients.iter().map(String::as_str).collect();
        let project_text = project_id.to_string();
        let recharged = self
            .provider
            .recharge_balance(BalanceRecharge {
                project_id: &project_text,
                balance: MarketplaceBalanceType::SmsOrCall,
                charge: InvoiceCharge {
                    customer_id,
                    item_text: SMS_OR_CALL_BALANCE_RECHARGE_ITEM,
                    amount_in_usd,
                },
                email: InvoiceEmailOptions {
                    send_invoice_by_email: project.send_invoices_by_email,
                    recipient_emails: &recipients,
                    project_id: Some(&project_text),
                },
                fills_low_balance: asked_by != AskedBy::Hand,
            })
            .await?;
        Ok(recharged)
    }

    /// Tells the project's owners of a recharge by hand, in the background: a mail server that
    /// does not answer never keeps whoever asked waiting.
    fn tell_owners_of_recharge(
        &self,
        project_id: Uuid,
        project: &BillingRow,
        amount_in_usd: f64,
        balance_in_usd_cents: i32,
    ) {
        let name = project.name();
        let subject = format!("SMS and Call Recharge Successful for project - {name}");
        let billed_through = project
            .marketplace()
            .map(|marketplace| {
                let marketplace = escape_html(cloud_marketplace_display_name(marketplace));
                format!(" It is billed through {marketplace}.")
            })
            .unwrap_or_default();
        let message = format!(
            "We have successfully recharged your SMS and Call balance for project - {} by {amount_in_usd}\u{00A0}USD. Your current balance is {}\u{00A0}USD.{billed_through}",
            escape_html(name),
            f64::from(balance_in_usd_cents) / 100.0,
        );
        let sender = self.clone();
        ou_runtime::requests::spawn(async move {
            sender.email_owners(project_id, &subject, &message).await;
        });
    }

    /// Tells the project's owners that Auto Recharge could not charge the balance, with what to
    /// put right (`body`, HTML): at most once a day, and the flag set when they are.
    async fn tell_owners_auto_recharge_failed(
        &self,
        project_id: Uuid,
        project: &BillingRow,
        body: &str,
    ) {
        if !self.claim_owner_notice(project_id).await {
            return;
        }
        if let Err(error) = sqlx::query(MARK_OWNERS_TOLD)
            .bind(project_id)
            .execute(&self.pool)
            .await
        {
            tracing::error!(%project_id, %error, "SMS and call balance: could not record that the owners of project {project_id} were told Auto Recharge failed.");
        }
        let subject = format!(
            "ACTION REQUIRED: SMS and Call Recharge Failed for project - {}",
            project.name()
        );
        self.email_owners(project_id, &subject, body).await;
    }

    /// Claims the day's window for telling the owners (`shouldSendBillingFailureNotice`): `true`
    /// for the one caller that is to tell them, and when the shared cache cannot say - a
    /// suppressed billing failure is worse than a duplicated one.
    async fn claim_owner_notice(&self, project_id: Uuid) -> bool {
        match self
            .notices
            .set_if_absent(
                &Self::owner_notice_key(project_id),
                Uuid::new_v4().to_string(),
                BILLING_FAILURE_NOTICE_WINDOW,
            )
            .await
        {
            Ok(claimed) => claimed,
            Err(error) => {
                tracing::warn!(%project_id, %error, "Billing failure notice throttle: the shared cache is unavailable, so the 24h window for project {project_id} ({SMS_AND_CALL_RECHARGE_FAILED_KIND}) is not enforced. Sending, because a suppressed billing failure is worse than a duplicated one.");
                true
            }
        }
    }

    /// Emails each of the project's owners `message` (`ProjectService.sendEmailToProjectOwners`):
    /// one owner's failure is logged, and nobody else's.
    async fn email_owners(&self, project_id: Uuid, subject: &str, message: &str) {
        let Some(mail) = &self.mail else {
            return;
        };
        let people = match owners(&self.service, project_id).await {
            Ok(people) => people,
            Err(error) => {
                tracing::error!(%project_id, %error, "SMS and call balance: the owners of project {project_id} could not be read, so nobody was emailed: {subject}");
                return;
            }
        };
        for owner in people {
            let Some(address) = owner
                .email
                .as_deref()
                .map(str::trim)
                .filter(|email| !email.is_empty())
            else {
                continue;
            };
            let mut vars = Map::new();
            vars.insert("subject".to_string(), json!(subject));
            vars.insert("message".to_string(), json!(message));
            let email = OutgoingEmail {
                to_email: address.to_string(),
                envelope: EmailEnvelope {
                    subject: subject.to_string(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                ..OutgoingEmail::default()
            };
            let options = EmailSendOptions {
                project_id: Some(project_id.to_string()),
                about: EmailAbout {
                    user_id: Some(owner.id.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            if let Err(error) = mail.send(&email, &options).await {
                tracing::error!(%project_id, user_id = %owner.id, %error, "SMS and call balance: an owner of project {project_id} could not be emailed: {subject}");
            }
        }
    }

    /// Tells the operator's Slack channel of the refill, in the background: a Slack that does
    /// not answer never fails a recharge that was made.
    fn tell_operator_of_refill(
        &self,
        project_id: Uuid,
        project: &BillingRow,
        amount_in_usd: f64,
        balance_in_usd_cents: i32,
        asked_by: AskedBy,
    ) {
        let Some((client, webhook_url)) = self.operator_slack.clone() else {
            return;
        };
        let text = balance_refilled_text(
            project_id,
            project,
            amount_in_usd,
            f64::from(balance_in_usd_cents) / 100.0,
            asked_by,
        );
        ou_runtime::requests::spawn(async move {
            if let Err(error) = client
                .send_incoming_webhook(&webhook_url, &text, None)
                .await
            {
                tracing::error!(%project_id, "Error sending slack message for SMS and call balance refill: {error}");
            }
        });
    }

    /// Takes the project's recharge lock, waiting for one under way; `None` when it cannot be
    /// taken (`takeLock`).
    async fn take_lock(&self, project_id: Uuid) -> Option<RenewableLockGuard> {
        match RenewableLockGuard::acquire_with_retry(
            Arc::clone(&self.lock),
            &Self::lock_key(project_id),
            self.lock_timeout,
            self.acquire_timeout,
            RenewableLockOptions::default(),
        )
        .await
        {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => {
                tracing::error!(%project_id, "SMS and call balance: could not take the recharge lock of project {project_id}: another recharge held it past the wait.");
                None
            }
            Err(error) => {
                tracing::error!(%project_id, %error, "SMS and call balance: could not take the recharge lock of project {project_id}.");
                None
            }
        }
    }

    /// Gives the lock back (`releaseLock`); never fails.
    async fn release_lock(&self, project_id: Uuid, lock: RenewableLockGuard) {
        if let Err(error) = lock.release().await {
            tracing::error!(%project_id, %error, "SMS and call balance: could not release the recharge lock of project {project_id}.");
        }
    }

    /// Whether a charge failed within the hour (`hasRecentFailure`). One that cannot be read
    /// reads as none: without the shared cache there is no lock either, so nothing is charged.
    async fn has_recent_failure(&self, project_id: Uuid) -> bool {
        match self.cache.get(&Self::failure_key(project_id)).await {
            Ok(failed_at) => failed_at.is_some_and(|at| !at.is_empty()),
            Err(error) => {
                tracing::error!(%project_id, %error, "SMS and call balance: could not read whether Auto Recharge of project {project_id} failed recently.");
                false
            }
        }
    }

    /// Remembers that a charge failed, for an hour (`rememberFailure`).
    async fn remember_failure(&self, project_id: Uuid) {
        let failed_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        if let Err(error) = self
            .cache
            .set(
                &Self::failure_key(project_id),
                failed_at,
                AUTO_RECHARGE_RETRY_AFTER,
            )
            .await
        {
            tracing::error!(%project_id, %error, "SMS and call balance: could not record that Auto Recharge of project {project_id} failed.");
        }
    }

    /// Forgets it: the card works (`forgetFailure`).
    async fn forget_failure(&self, project_id: Uuid) {
        if let Err(error) = self.cache.delete(&Self::failure_key(project_id)).await {
            tracing::error!(%project_id, %error, "SMS and call balance: could not clear the Auto Recharge failure of project {project_id}.");
        }
    }
}

#[async_trait]
impl AutoRechargeHandler for SmsOrCallAutoRecharge {
    async fn recharge_if_balance_is_low(&self, project_id: Uuid) -> Result<i32, String> {
        self.recharge_when_low(project_id, None)
            .await
            .map_err(|error| error.to_string())
    }
}

/// The project's customer at the payment provider, when it has one.
fn customer_id(project: &BillingRow) -> Option<&str> {
    project
        .payment_provider_customer_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// The email about a charge of Auto Recharge's that failed with `error`, and what to put right:
/// the purchase on the marketplace, a payment method, or the card. The project's name is text
/// OneUptime did not write, placed in HTML: escaped.
fn auto_recharge_failed_text(project: &BillingRow, error: &AutoRechargeError) -> String {
    let put_right = match error {
        AutoRechargeError::NoPaymentMethods => "We could not find a payment method for the project. Please add a payment method in Project Settings.".to_string(),
        _ if project.marketplace().is_none() => "Please make sure your payment method is up to date and has sufficient balance. You can add new payment methods in Project Settings.".to_string(),
        AutoRechargeError::Charge(BillingError::BadData(words) | BillingError::InvalidInput(words)) => escape_html(words),
        _ => "Please try again later.".to_string(),
    };
    format!(
        "We have tried to recharge your SMS and Call balance for project - {} and failed. {put_right}",
        escape_html(project.name())
    )
}

/// The addresses a list names (`Email.parseList`): split on commas, semicolons and white
/// space, each once.
fn parse_email_list(value: Option<&str>) -> Vec<String> {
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

/// An amount in US dollars as the operator's messages show it (`OperatorSlackNotice.formatUsd`):
/// `$20 USD`, `$20.50 USD`, `-$1.50 USD`, held to its unit by a no-break space.
pub fn format_usd(amount_in_usd: f64) -> String {
    if !amount_in_usd.is_finite() {
        return "N/A".to_string();
    }
    let sign = if amount_in_usd < 0.0 { "-" } else { "" };
    let absolute = amount_in_usd.abs();
    let digits = if absolute.fract() == 0.0 {
        format!("{absolute:.0}")
    } else {
        format!("{absolute:.2}")
    };
    format!("{sign}${digits}\u{00A0}USD")
}

/// The operator's Slack message of a refill (`OperatorSlackNotice.getBalanceRefilledText`, SMS
/// and call balance): every value OneUptime did not write placed as text.
fn balance_refilled_text(
    project_id: Uuid,
    project: &BillingRow,
    amount_in_usd: f64,
    current_balance_in_usd: f64,
    asked_by: AskedBy,
) -> String {
    let text = |value: &str| escape_markdown_value(value, false);
    let recharge_type = match asked_by {
        AskedBy::Message => "Auto Recharge",
        AskedBy::SavingAutoRecharge | AskedBy::Hand => "Manual",
    };
    let mut lines = vec![
        "**SMS and Call Balance Refilled:**".to_string(),
        format!(
            "**Project Name:** {}",
            text(if project.name().is_empty() {
                "N/A"
            } else {
                project.name()
            })
        ),
        format!("**Project ID:** {project_id}"),
        format!("**Refill Amount:** {}", text(&format_usd(amount_in_usd))),
        format!(
            "**Current Balance:** {}",
            text(&format_usd(current_balance_in_usd))
        ),
        format!("**Recharge Type:** {recharge_type}"),
    ];
    let trimmed = |value: &Option<String>| value.as_deref().unwrap_or_default().trim().to_string();
    let name = trimmed(&project.created_owner_name);
    let email = trimmed(&project.created_owner_email);
    let created_by = match (name.is_empty(), email.is_empty()) {
        (false, false) => Some(format!("{name} ({email})")),
        (false, true) => Some(name),
        (true, false) => Some(email),
        (true, true) => None,
    };
    if let Some(created_by) = created_by {
        lines.push(format!("**Project Created By:** {}", text(&created_by)));
    }
    markdown_to_slack_mrkdwn(&lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_recharge_runs_below_the_balance_it_recharges_at_and_only_when_set_up() {
        let settings = AutoRechargeSettings {
            is_enabled: true,
            recharge_by_in_usd: 20,
            when_balance_falls_to_in_usd: 10,
        };
        assert!(settings.needs_recharge(0));
        assert!(settings.needs_recharge(999));
        assert!(settings.needs_recharge(-40));
        // At the balance it recharges at, it does not: strictly below, as Node compared.
        assert!(!settings.needs_recharge(1000));
        assert!(!settings.needs_recharge(2500));
        for off in [
            AutoRechargeSettings {
                is_enabled: false,
                ..settings
            },
            AutoRechargeSettings {
                recharge_by_in_usd: 0,
                ..settings
            },
            AutoRechargeSettings {
                when_balance_falls_to_in_usd: 0,
                ..settings
            },
        ] {
            assert!(!off.is_set_up());
            assert!(!off.needs_recharge(0));
        }
    }

    #[test]
    fn the_keys_are_nodes() {
        let project = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        assert_eq!(
            SmsOrCallAutoRecharge::lock_key(project),
            "mutex:NotificationService.recharge-01234567-89ab-cdef-0123-456789abcdef"
        );
        assert_eq!(
            SmsOrCallAutoRecharge::failure_key(project),
            "sms-or-call-auto-recharge-failed-01234567-89ab-cdef-0123-456789abcdef"
        );
        assert_eq!(
            SmsOrCallAutoRecharge::owner_notice_key(project),
            "billing-failure-notice-01234567-89ab-cdef-0123-456789abcdef-sms-and-call-recharge-failed"
        );
    }

    #[test]
    fn finance_addresses_are_read_as_node_read_them() {
        assert_eq!(
            parse_email_list(Some(
                " Finance@Acme.test; billing@acme.test,finance@acme.test  ap@acme.test "
            )),
            vec!["finance@acme.test", "billing@acme.test", "ap@acme.test"]
        );
        assert!(parse_email_list(None).is_empty());
    }

    #[test]
    fn the_operator_is_told_the_refill_in_slack_words() {
        let project_id = Uuid::from_u128(7);
        let project = BillingRow {
            name: Some("<!channel> Acme".to_string()),
            created_owner_name: Some("Jane".to_string()),
            created_owner_email: Some("jane@acme.test".to_string()),
            ..BillingRow::default()
        };
        let text = balance_refilled_text(project_id, &project, 25.0, 24.95, AskedBy::Message);
        let project_line = format!("*Project ID:* {project_id}");
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            vec![
                "*SMS and Call Balance Refilled:*",
                // Neither a mention nor markup: the name is text.
                "*Project Name:* &lt;\u{2060}!channel&gt; Acme",
                project_line.as_str(),
                "*Refill Amount:* $25\u{00A0}USD",
                "*Current Balance:* $24.95\u{00A0}USD",
                "*Recharge Type:* Auto Recharge",
                "*Project Created By:* Jane (jane@acme.test)",
            ]
        );
        assert_eq!(format_usd(-1.5), "-$1.50\u{00A0}USD");
        assert_eq!(format_usd(f64::NAN), "N/A");

        // Somebody asked for it; and whoever created the project, as far as anybody knows.
        for (name, email, created_by) in [
            (Some("Jane"), None, Some("*Project Created By:* Jane")),
            (
                None,
                Some("jane@acme.test"),
                Some("*Project Created By:* jane@acme.test"),
            ),
            (None, None, None),
        ] {
            let project = BillingRow {
                created_owner_name: name.map(str::to_string),
                created_owner_email: email.map(str::to_string),
                ..BillingRow::default()
            };
            let text = balance_refilled_text(project_id, &project, 10.0, 10.0, AskedBy::Hand);
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines.get(1), Some(&"*Project Name:* N/A"));
            assert_eq!(lines.get(5), Some(&"*Recharge Type:* Manual"));
            assert_eq!(lines.get(6).copied(), created_by);
        }
    }

    #[test]
    fn who_asked_is_told_what_failed_and_with_which_status() {
        let refused = |words: &str| {
            format!("Your payment could not be completed: {words} Please update your payment method in Project Settings > Billing and Invoices > Billing and try again.")
        };
        let told = |error: AutoRechargeError| {
            let error = DbError::from(error);
            (error.http_status(), error.to_string())
        };
        assert_eq!(
            told(AutoRechargeError::Charge(BillingError::StripeApi {
                status: 402,
                message: "Your card was declined.".to_string(),
            })),
            (400, refused("Your card was declined."))
        );
        assert_eq!(
            told(AutoRechargeError::NoPaymentMethods),
            (400, NO_PAYMENT_METHODS_MESSAGE.to_string())
        );
        assert_eq!(
            told(AutoRechargeError::NoProject),
            (400, "Project not found".to_string())
        );
        // What nobody can put right by changing the card is the server's.
        for error in [
            AutoRechargeError::ProjectGone(Uuid::from_u128(7)),
            AutoRechargeError::Charge(BillingError::Api("No invoice.".to_string())),
        ] {
            assert_eq!(told(error).0, 500);
        }
    }
}
