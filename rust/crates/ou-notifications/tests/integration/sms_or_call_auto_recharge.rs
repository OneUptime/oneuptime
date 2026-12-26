//! Recharging a project's SMS and call balance: by Auto Recharge before a message the balance
//! cannot pay for (#15626), by hand, and as Auto Recharge is saved (#17139), as Node's
//! `NotificationService` did it: against a real PostgreSQL, with the payment provider faked, and
//! each SMS sent through the Notification service's internal send route to a fake Twilio on
//! 127.0.0.1.
//!
//! - An empty balance with Auto Recharge on is charged once, what Auto Recharge adds, invoiced
//!   "SMS or Call Balance Recharge", and the SMS goes out, paid from the balance it added.
//! - A charge that fails holds the SMS back, is not tried again within the hour, and the
//!   project's owners are owed the news once; after the hour, a card that works is charged.
//! - Two messages at once charge the card once.
//! - A project without a payment method is not charged; one a cloud marketplace bills is
//!   recharged through the marketplace.
//! - A recharge by hand is told to the owners, and a message that finds the balance low meanwhile
//!   charges nothing. One that fails is told to whoever asked, and to nobody else.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::router_support::{post_json, router, BoxError, FakeProvider, RecordingMailTransport};
use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use ou_billing::{
    BalanceRecharge, BalanceRecharged, BillingError, BillingProvider, BillingSubscription, Invoice,
    InvoiceCharge, InvoiceEmailOptions, InvoicePaymentResult, MarketplaceBalanceRecharge,
    MarketplaceBalanceType, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_db_pg::testing::owed_notices;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, EmailServer, SendGridConfig,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::project_messaging::{
    register_auto_recharge_handler, AutoRechargeHandler, MessagingCostConfig, ProjectSendChecks,
};
use ou_notifications::project_notices::{RechargeFailedNotice, RECHARGE_FAILED_NOTICE_JOB_NAME};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::slack::SlackClient;
use ou_notifications::sms_or_call_auto_recharge::{
    AutoRechargeChange, SmsOrCallAutoRecharge, NO_PAYMENT_METHODS_MESSAGE,
    SMS_OR_CALL_BALANCE_RECHARGE_ITEM,
};
use ou_notifications::voice_sms::TwilioClient;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), BoxError>;

// concat! keeps GitHub's secret scanning from reading this test value as a real account SID.
const ACCOUNT_SID: &str = concat!("AC", "0123456789abcdef0123456789abcdef");
const TO: &str = "+15557654321";
const OWNER: &str = "owner@acme.test";
const CUSTOMER: &str = "cus_acme";
const DECLINED: &str = "Your card was declined.";

/// What an SMS costs on these tests' billed server.
const SMS_COST_CENTS: i32 = 5;
/// What a call of up to a minute costs.
const CALL_COST_CENTS: i32 = 7;

/// What the fake payment provider was asked to charge.
#[derive(Debug, Clone, PartialEq)]
struct Charged {
    customer_id: String,
    item: String,
    amount_in_usd: f64,
    send_invoice_by_email: bool,
    recipient_emails: Vec<String>,
    project_id: Option<String>,
}

/// A top-up the fake marketplace was asked to bill.
#[derive(Debug, Clone, PartialEq)]
struct MarketplaceTopUp {
    project_id: String,
    balance_type: MarketplaceBalanceType,
    amount_in_usd: f64,
    is_automatic: bool,
}

/// A payment provider that charges what it is asked to, after `charge_takes` - or refuses as a
/// declined card does - and records every try.
#[derive(Debug)]
struct FakePayments {
    has_payment_method: Mutex<bool>,
    declines: Mutex<Option<String>>,
    charge_takes: Mutex<Duration>,
    /// A charge does not go through while this is set.
    is_held: AtomicBool,
    tries: Mutex<Vec<Charged>>,
    charged: Mutex<Vec<Charged>>,
    marketplace: Mutex<Vec<MarketplaceTopUp>>,
    /// What it answers when it keeps what it charged for, and so credits the balance itself.
    keeps_records: Mutex<Option<Result<BalanceRecharged, BillingError>>>,
    /// Of each recharge it was asked for, whether it fills a low balance up.
    fills_low_balance: Mutex<Vec<bool>>,
}

impl Default for FakePayments {
    fn default() -> Self {
        Self {
            has_payment_method: Mutex::new(true),
            declines: Mutex::new(None),
            charge_takes: Mutex::new(Duration::ZERO),
            is_held: AtomicBool::new(false),
            tries: Mutex::new(Vec::new()),
            charged: Mutex::new(Vec::new()),
            marketplace: Mutex::new(Vec::new()),
            keeps_records: Mutex::new(None),
            fills_low_balance: Mutex::new(Vec::new()),
        }
    }
}

impl FakePayments {
    fn tries(&self) -> usize {
        self.tries.lock().len()
    }

    fn charged(&self) -> Vec<Charged> {
        self.charged.lock().clone()
    }
}

#[async_trait]
impl BillingProvider for FakePayments {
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
        Err(BillingError::NotEnabled)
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
        Err(BillingError::NotEnabled)
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn has_payment_methods(&self, customer_id: &str) -> Result<bool, BillingError> {
        Ok(customer_id == CUSTOMER && *self.has_payment_method.lock())
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoice(&self, _: &str, _: &str) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.generate_invoice_and_charge_customer_with_email(charge, None)
            .await
    }
    async fn generate_invoice_and_charge_customer_with_email(
        &self,
        charge: InvoiceCharge<'_>,
        email: Option<InvoiceEmailOptions<'_>>,
    ) -> Result<(), BillingError> {
        let charged = Charged {
            customer_id: charge.customer_id.to_string(),
            item: charge.item_text.to_string(),
            amount_in_usd: charge.amount_in_usd,
            send_invoice_by_email: email.is_some_and(|email| email.send_invoice_by_email),
            recipient_emails: email
                .map(|email| {
                    email
                        .recipient_emails
                        .iter()
                        .map(|e| e.to_string())
                        .collect()
                })
                .unwrap_or_default(),
            project_id: email.and_then(|email| email.project_id.map(str::to_string)),
        };
        self.tries.lock().push(charged.clone());
        let takes = *self.charge_takes.lock();
        tokio::time::sleep(takes).await;
        while self.is_held.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if let Some(words) = self.declines.lock().clone() {
            return Err(BillingError::StripeApi {
                status: 402,
                message: words,
            });
        }
        self.charged.lock().push(charged);
        Ok(())
    }
    async fn recharge_balance(
        &self,
        recharge: BalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        assert_eq!(recharge.balance, MarketplaceBalanceType::SmsOrCall);
        self.fills_low_balance
            .lock()
            .push(recharge.fills_low_balance);
        if let Some(answer) = self.keeps_records.lock().clone() {
            return answer;
        }
        self.generate_invoice_and_charge_customer_with_email(recharge.charge, Some(recharge.email))
            .await
            .map(|()| BalanceRecharged::Charged)
    }
    async fn record_marketplace_balance_recharge(
        &self,
        recharge: MarketplaceBalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        self.marketplace.lock().push(MarketplaceTopUp {
            project_id: recharge.project_id.to_string(),
            balance_type: recharge.balance_type,
            amount_in_usd: recharge.amount_in_usd,
            is_automatic: recharge.is_automatic,
        });
        if let Some(answer) = self.keeps_records.lock().clone() {
            return answer;
        }
        if let Some(words) = self.declines.lock().clone() {
            if let Some(msg) = words.strip_prefix("BADDATA:") {
                return Err(BillingError::BadData(msg.to_owned()));
            }
            return Err(BillingError::StripeApi {
                status: 503,
                message: words,
            });
        }
        Ok(BalanceRecharged::Charged)
    }
}

/// The Auto Recharge the server registers, counting the messages that asked it.
#[derive(Debug)]
struct Counted {
    inner: SmsOrCallAutoRecharge,
    asked: AtomicUsize,
}

#[async_trait]
impl AutoRechargeHandler for Counted {
    async fn recharge_if_balance_is_low(&self, project_id: Uuid) -> Result<i32, String> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.inner.recharge_if_balance_is_low(project_id).await
    }
}

/// The server's email, sent into a recording transport.
#[derive(Debug)]
struct RecordingTransports(Arc<RecordingMailTransport>);

#[async_trait]
impl MailTransport for RecordingTransports {
    fn provider_name(&self) -> &'static str {
        "Recording"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[async_trait]
impl MailTransports for RecordingTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingTransports(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingTransports(Arc::clone(&self.0)))
    }
}

/// How the project is billed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Billed {
    OnItsCard,
    ThroughAwsMarketplace,
}

/// A billed server with one project, its Auto Recharge on (25 USD at 10 USD), and its owner.
struct World {
    _database: TestPgDatabase,
    pool: PgPool,
    app: Router,
    project_id: Uuid,
    twilio: FakeProvider,
    operator_slack: FakeProvider,
    payments: Arc<FakePayments>,
    mail: Arc<RecordingMailTransport>,
    cache: Arc<LocalCacheBackend>,
    auto_recharge: Arc<Counted>,
}

impl World {
    async fn start(balance_in_usd_cents: i32, billed: Billed) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "name", "slug", "enableSmsNotifications", "enableCallNotifications",
                   "smsOrCallCurrentBalanceInUSDCents", "enableAutoRechargeSmsOrCallBalance",
                   "autoRechargeSmsOrCallByBalanceInUSD",
                   "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD",
                   "paymentProviderCustomerId", "billingMarketplace", "sendInvoicesByEmail",
                   "financeAccountingEmail", "createdOwnerName", "createdOwnerEmail",
                   "lowCallAndSMSBalanceNotificationSentToOwners", "version"
               ) VALUES ($1, 'Acme', $2, TRUE, TRUE, $3, TRUE, 25, 10, $4, $5, TRUE,
                         'Finance@Acme.test; ap@acme.test', 'Jane Doe', 'jane@acme.test',
                         TRUE, 1)"#,
        )
        .bind(project_id)
        .bind(project_id.to_string())
        .bind(balance_in_usd_cents)
        .bind(CUSTOMER)
        .bind((billed == Billed::ThroughAwsMarketplace).then_some("AWS"))
        .execute(&pool)
        .await?;
        seed_owner(&pool, project_id).await?;

        let mail = Arc::new(RecordingMailTransport::default());
        let mail_service = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(RecordingTransports(Arc::clone(&mail))),
            // The server's own email, which the recording transport takes the place of.
            read_server_email_environment(&BTreeMap::from(
                [
                    ("GLOBAL_EMAIL_SERVER_TYPE", "sendgrid"),
                    ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@ou.test"),
                    ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
                    ("GLOBAL_EMAIL_SENDGRID_API_KEY", "sendgrid-test-value"),
                ]
                .map(|(name, value)| (name.to_string(), value.to_string())),
            )),
            EmailRenderSettings::default(),
            "https://ou.test/admin".to_string(),
        ));
        let payments = Arc::new(FakePayments::default());
        let cache = Arc::new(LocalCacheBackend::new(10_000));
        let operator_slack = FakeProvider::start(StatusCode::OK, "ok").await?;
        let auto_recharge = Arc::new(Counted {
            inner: SmsOrCallAutoRecharge::new(
                pool.clone(),
                Arc::clone(&service),
                Arc::clone(&payments) as Arc<dyn BillingProvider>,
                Arc::clone(&cache) as _,
                Arc::clone(&cache) as _,
            )
            .with_owner_mail(mail_service)
            .with_operator_slack(
                Arc::new(SlackClient::new(operator_slack.base_url.clone(), false)),
                Some(format!(
                    "{}/services/T0/B0/operator",
                    operator_slack.base_url
                )),
            ),
            asked: AtomicUsize::new(0),
        });
        // As the server registers it when it starts: every message's gate asks it.
        register_auto_recharge_handler(Some(Arc::clone(&auto_recharge) as _));

        let twilio = FakeProvider::start(StatusCode::CREATED, r#"{"sid":"SM42"}"#).await?;
        let checks = ProjectSendChecks::new(
            pool.clone(),
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            true,
            MessagingCostConfig {
                sms_default_cents: SMS_COST_CENTS,
                call_default_cents_per_min: CALL_COST_CENTS,
                ..MessagingCostConfig::default()
            },
        );
        let state = NotificationRouterState {
            twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
            twilio_client: Some(Arc::new(TwilioClient::new(
                ACCOUNT_SID,
                "twilio-auth-token",
                "+15550001111",
                Some(twilio.base_url.clone()),
            ))),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, None)
        .with_project_send_checks(checks);
        Ok(Some(Self {
            _database: database,
            pool,
            app: router(state),
            project_id,
            twilio,
            operator_slack,
            payments,
            mail,
            cache,
            auto_recharge,
        }))
    }

    /// Sends an SMS of the project through the internal send route.
    async fn sms(&self) -> Result<(), BoxError> {
        let reply = post_json(
            &self.app,
            "/sms/send",
            &json!({ "to": TO, "message": "Checkout API is down", "projectId": self.project_id }),
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
        Ok(())
    }

    /// Places a call of the project through the internal send route.
    async fn call(&self) -> Result<(), BoxError> {
        let call = json!({
            "to": TO,
            "steps": [{ "type": "say", "message": "Checkout API is down" }],
            "projectId": self.project_id,
        });
        let reply = post_json(&self.app, "/call/make-call", &call).await?;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
        Ok(())
    }

    /// Lets the charge that is held go through once `messages` have asked Auto Recharge, or after
    /// a minute.
    async fn charge_once_asked(&self, messages: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while self.auto_recharge.asked.load(Ordering::SeqCst) < messages
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.payments.is_held.store(false, Ordering::SeqCst);
    }

    /// The SMS and calls that reached Twilio.
    fn sent(&self) -> usize {
        self.twilio.requests().len()
    }

    async fn balance(&self) -> Result<i32, BoxError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(self.project_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// `lowCallAndSMSBalanceNotificationSentToOwners` and
    /// `failedCallAndSMSBalanceChargeNotificationSentToOwners`.
    async fn owner_notice_flags(&self) -> Result<(bool, bool), BoxError> {
        Ok(sqlx::query_as(
            r#"SELECT "lowCallAndSMSBalanceNotificationSentToOwners",
                      "failedCallAndSMSBalanceChargeNotificationSentToOwners"
                 FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(self.project_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The project's SMS logs, oldest first.
    async fn sms_statuses(&self) -> Result<Vec<String>, BoxError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "status" FROM "SmsLog" WHERE "projectId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// When the last charge that failed is remembered, as Project Settings reads it.
    async fn failure_remembered(&self) -> Result<Option<String>, BoxError> {
        Ok(self
            .cache
            .get(&SmsOrCallAutoRecharge::failure_key(self.project_id))
            .await?)
    }

    /// What the owners are owed about recharges that failed.
    async fn owed(&self) -> Result<Vec<RechargeFailedNotice>, BoxError> {
        let owed = owed_notices(&self.pool, RECHARGE_FAILED_NOTICE_JOB_NAME).await?;
        let owed = owed.into_iter().map(serde_json::from_value);
        Ok(owed.collect::<Result<_, _>>()?)
    }

    /// The emails the owners were sent: their subject and body.
    fn owner_emails(&self) -> Vec<(String, String)> {
        self.mail
            .sent()
            .into_iter()
            .filter(|email| email.to == OWNER)
            .map(|email| (email.subject, email.html))
            .collect()
    }

    /// The emails the owners were sent, once `expected` of them sent in the background arrived.
    async fn owner_emails_sent(&self, expected: usize) -> Vec<(String, String)> {
        for _ in 0..100 {
            if self.owner_emails().len() >= expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.owner_emails()
    }

    /// Recharges the balance by hand.
    async fn recharge(&self, amount_in_usd: f64) -> Result<i32, DbError> {
        self.auto_recharge
            .inner
            .recharge_balance(self.project_id, amount_in_usd)
            .await
    }

    /// Recharges the balance as somebody saves Auto Recharge as `change`.
    async fn save(&self, change: AutoRechargeChange) -> Result<i32, DbError> {
        self.auto_recharge
            .inner
            .recharge_as_saved(self.project_id, &change)
            .await
    }

    /// The operator's Slack messages, once the refill notice posted in the background arrived.
    async fn operator_slack_texts(&self, expected: usize) -> Result<Vec<String>, BoxError> {
        for _ in 0..100 {
            if self.operator_slack.requests().len() >= expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut texts = Vec::new();
        for request in self.operator_slack.requests() {
            let body = request.json()?;
            let sections = body["blocks"].as_array().cloned().unwrap_or_default();
            texts.push(
                sections
                    .iter()
                    .filter_map(|block| block["text"]["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        Ok(texts)
    }
}

/// A Project Owner of the project, who accepted the invitation.
async fn seed_owner(pool: &PgPool, project_id: Uuid) -> Result<(), BoxError> {
    let (user, team) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Olivia Owner', $2, $3)"#,
    )
    .bind(user)
    .bind(OWNER)
    .bind(user.to_string())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Owners', $3)"#,
    )
    .bind(team)
    .bind(project_id)
    .bind(team.to_string())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
               "isBlockPermission", "scope")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', FALSE, 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team)
    .execute(pool)
    .await?;
    Ok(())
}

/// An empty balance with Auto Recharge on is charged once - what Auto Recharge adds, invoiced
/// "SMS or Call Balance Recharge" to the finance addresses as the project asks - and the SMS goes
/// out, paid from the balance it added. The credit re-arms the owners' balance notices, no owner
/// is emailed about a recharge nobody pressed anything for, and the operator's Slack channel hears
/// of the refill. A message the balance pays for asks for no recharge.
#[tokio::test]
async fn an_empty_balance_with_auto_recharge_on_is_charged_once_and_the_sms_goes_out() -> TestResult
{
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };

    world.sms().await?;

    assert_eq!(world.sent(), 1, "the SMS went out");
    assert_eq!(
        world.payments.charged(),
        vec![Charged {
            customer_id: CUSTOMER.to_string(),
            item: SMS_OR_CALL_BALANCE_RECHARGE_ITEM.to_string(),
            amount_in_usd: 25.0,
            send_invoice_by_email: true,
            recipient_emails: vec!["finance@acme.test".to_string(), "ap@acme.test".to_string()],
            project_id: Some(world.project_id.to_string()),
        }]
    );
    assert_eq!(world.payments.marketplace.lock().len(), 0);
    assert_eq!(world.balance().await?, 2500 - SMS_COST_CENTS);
    assert_eq!(world.sms_statuses().await?.len(), 1);
    assert_eq!(world.owner_notice_flags().await?, (false, false));
    assert_eq!(world.failure_remembered().await?, None);
    assert!(world.owed().await?.is_empty());
    assert!(
        world.owner_emails().is_empty(),
        "{:?}",
        world.owner_emails()
    );
    let slack = world.operator_slack_texts(1).await?;
    assert_eq!(slack.len(), 1, "{slack:?}");
    for line in [
        "*SMS and Call Balance Refilled:*",
        "*Project Name:* Acme",
        &format!("*Project ID:* {}", world.project_id),
        "*Refill Amount:* $25\u{00A0}USD",
        "*Current Balance:* $25\u{00A0}USD",
        "*Recharge Type:* Auto Recharge",
        "*Project Created By:* Jane Doe (jane@acme.test)",
    ] {
        assert!(slack[0].lines().any(|l| l == line), "{line}: {}", slack[0]);
    }

    // The balance pays for the next one: nothing is charged, and Auto Recharge is not asked.
    world.sms().await?;
    assert_eq!(world.sent(), 2);
    assert_eq!(world.payments.tries(), 1);
    assert_eq!(world.auto_recharge.asked.load(Ordering::SeqCst), 1);
    assert_eq!(world.balance().await?, 2500 - 2 * SMS_COST_CENTS);
    Ok(())
}

/// A charge that fails holds the SMS back as Low Balance and is remembered for an hour, where
/// Project Settings reads Auto Recharge's state: the messages sent meanwhile do not try the card
/// again. The project's owners are owed once what to put right, and
/// `failedCallAndSMSBalanceChargeNotificationSentToOwners` is set once they have it. When the hour
/// is over, a card that works is charged, the SMS goes out, the failure is forgotten, and there is
/// nothing left to tell.
#[tokio::test]
async fn a_failed_charge_holds_the_sms_back_and_is_not_tried_again_within_the_hour() -> TestResult {
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };
    *world.payments.declines.lock() = Some(DECLINED.to_string());

    world.sms().await?;

    assert_eq!(world.sent(), 0, "nothing went out");
    assert_eq!(world.sms_statuses().await?, vec!["Low Balance".to_string()]);
    assert_eq!(world.payments.tries(), 1);
    assert!(world.payments.charged().is_empty());
    assert_eq!(world.balance().await?, 0);
    assert!(
        world
            .failure_remembered()
            .await?
            .is_some_and(|at| at.ends_with('Z')),
        "the failure is remembered, when it happened"
    );
    let owed = world.owed().await?;
    assert_eq!(owed.len(), 1, "{owed:?}");
    let email = owed[0].email(&world.pool).await?;
    let email = email.ok_or("there is nothing to tell")?;
    assert_eq!(email.project_id, world.project_id);
    assert_eq!(
        email.subject,
        "ACTION REQUIRED: SMS and Call Recharge Failed for project - Acme"
    );
    assert!(
        email.html.contains(
            "We have tried to recharge your SMS and Call balance for project - Acme and failed. Please make sure your payment method is up to date and has sufficient balance. You can add new payment methods in Project Settings."
        ),
        "{}",
        email.html
    );
    assert!(!world.owner_notice_flags().await?.1, "nobody has it yet");
    owed[0].note_told(&world.pool).await?;
    assert!(world.owner_notice_flags().await?.1);

    // Within the hour: held back again, and the card is not tried again, nor more owed.
    world.sms().await?;
    assert_eq!(world.sent(), 0);
    assert_eq!(world.payments.tries(), 1, "not tried again within the hour");
    assert_eq!(world.owed().await?, owed);
    assert_eq!(
        world.sms_statuses().await?,
        vec!["Low Balance".to_string(), "Low Balance".to_string()]
    );

    // The hour is over (the memory of the failure expires), and the card works now.
    world
        .cache
        .delete(&SmsOrCallAutoRecharge::failure_key(world.project_id))
        .await?;
    *world.payments.declines.lock() = None;
    world.sms().await?;
    assert_eq!(world.sent(), 1);
    assert_eq!(world.payments.tries(), 2);
    assert_eq!(world.payments.charged().len(), 1);
    assert_eq!(world.balance().await?, 2500 - SMS_COST_CENTS);
    assert_eq!(world.failure_remembered().await?, None);
    assert_eq!(world.owner_notice_flags().await?, (false, false));
    assert_eq!(owed[0].email(&world.pool).await?, None);
    Ok(())
}

/// Two messages that find the balance used up at the same moment both ask Auto Recharge, and the
/// card is charged once: the second waits for the recharge lock, finds the balance the first one
/// added, and charges nothing. Both go out.
#[tokio::test]
async fn two_messages_at_once_charge_the_card_once() -> TestResult {
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };
    // The second message asks while the first one's charge is under way.
    world.payments.is_held.store(true, Ordering::SeqCst);

    let (first, second, ()) = tokio::join!(world.sms(), world.sms(), world.charge_once_asked(2));
    first?;
    second?;

    assert_eq!(world.auto_recharge.asked.load(Ordering::SeqCst), 2);
    assert_eq!(world.payments.tries(), 1, "charged once");
    assert_eq!(world.sent(), 2, "both went out");
    assert_eq!(world.balance().await?, 2500 - 2 * SMS_COST_CENTS);
    Ok(())
}

/// A project without a payment method is not charged: the SMS is held back, the failure is
/// remembered, and the owners are owed once that they add a payment method - not also that the
/// card failed.
#[tokio::test]
async fn a_project_without_a_payment_method_is_not_charged_and_its_owners_are_told_once(
) -> TestResult {
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };
    *world.payments.has_payment_method.lock() = false;

    world.sms().await?;

    assert_eq!(world.sent(), 0);
    assert_eq!(world.payments.tries(), 0);
    assert!(world.failure_remembered().await?.is_some());
    let owed = world.owed().await?;
    assert_eq!(owed.len(), 1, "{owed:?}");
    assert!(
        owed[0].html.contains(
            "We have tried to recharge your SMS and Call balance for project - Acme and failed. We could not find a payment method for the project. Please add a payment method in Project Settings."
        ),
        "{}",
        owed[0].html
    );
    Ok(())
}

/// A project a cloud marketplace bills has the recharge billed through the marketplace, as Auto
/// Recharge's, and no card is charged; the SMS, or the call, goes out on the balance it added.
#[tokio::test]
async fn a_project_a_cloud_marketplace_bills_is_recharged_through_it() -> TestResult {
    for is_call in [false, true] {
        let Some(world) = World::start(0, Billed::ThroughAwsMarketplace).await? else {
            return Ok(());
        };

        let cost_cents = if is_call {
            world.call().await?;
            CALL_COST_CENTS
        } else {
            world.sms().await?;
            SMS_COST_CENTS
        };

        assert_eq!(
            world.payments.marketplace.lock().clone(),
            vec![MarketplaceTopUp {
                project_id: world.project_id.to_string(),
                balance_type: MarketplaceBalanceType::SmsOrCall,
                amount_in_usd: 25.0,
                is_automatic: true,
            }]
        );
        assert_eq!(world.payments.tries(), 0, "no card is charged");
        assert_eq!(world.sent(), 1);
        assert_eq!(world.balance().await?, 2500 - cost_cents);
    }
    Ok(())
}

/// Auto Recharge adds to a balance below the balance it recharges at, never to one at it: a
/// balance of exactly 10 USD pays for the SMS as it is, and the one it leaves, just below, is
/// recharged before the next.
#[tokio::test]
async fn a_balance_at_the_balance_auto_recharge_recharges_at_is_not_recharged() -> TestResult {
    let Some(world) = World::start(1000, Billed::OnItsCard).await? else {
        return Ok(());
    };

    world.sms().await?;
    assert_eq!(world.sent(), 1);
    assert_eq!(world.payments.tries(), 0);
    assert_eq!(world.balance().await?, 1000 - SMS_COST_CENTS);

    world.sms().await?;
    assert_eq!(world.sent(), 2);
    assert_eq!(world.payments.tries(), 1);
    assert_eq!(
        world.balance().await?,
        1000 - SMS_COST_CENTS + 2500 - SMS_COST_CENTS
    );
    Ok(())
}

/// A server with no Auto Recharge registered - one that does not bill its projects, or has no
/// payment provider to charge - charges nothing: an empty balance holds the SMS back.
#[tokio::test]
async fn without_auto_recharge_registered_an_empty_balance_holds_the_sms_back() -> TestResult {
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };
    register_auto_recharge_handler(None);

    world.sms().await?;

    assert_eq!(world.sent(), 0);
    assert_eq!(world.payments.tries(), 0);
    assert_eq!(world.sms_statuses().await?, vec!["Low Balance".to_string()]);
    Ok(())
}

/// A recharge by hand charges the card the amount asked for, whatever the balance is, and emails
/// the owners what was added and what the balance is now: for most projects that email is the only
/// sign that the card was charged. One a cloud marketplace bills says so.
#[tokio::test]
async fn a_recharge_by_hand_charges_the_card_and_is_told_to_the_owners() -> TestResult {
    for billed in [Billed::OnItsCard, Billed::ThroughAwsMarketplace] {
        let Some(world) = World::start(1250, billed).await? else {
            return Ok(());
        };
        sqlx::query(r#"UPDATE "Project" SET "name" = 'Acme & Sons' WHERE "_id" = $1"#)
            .bind(world.project_id)
            .execute(&world.pool)
            .await?;

        assert_eq!(world.recharge(20.5).await?, 3300, "{billed:?}");

        assert_eq!(world.balance().await?, 3300);
        let (cards, marketplace, billed_through) = match billed {
            Billed::OnItsCard => (vec![20.5], vec![], ""),
            Billed::ThroughAwsMarketplace => (
                vec![],
                vec![(20.5, false)],
                " It is billed through AWS Marketplace.",
            ),
        };
        let charged: Vec<f64> = world
            .payments
            .charged()
            .iter()
            .map(|charge| charge.amount_in_usd)
            .collect();
        assert_eq!(charged, cards, "{billed:?}");
        let topped_up: Vec<(f64, bool)> = world
            .payments
            .marketplace
            .lock()
            .iter()
            .map(|top_up| (top_up.amount_in_usd, top_up.is_automatic))
            .collect();
        assert_eq!(topped_up, marketplace, "{billed:?}");
        let emails = world.owner_emails_sent(1).await;
        assert_eq!(emails.len(), 1, "{emails:?}");
        assert_eq!(
            emails[0].0,
            "SMS and Call Recharge Successful for project - Acme & Sons"
        );
        let told = format!("We have successfully recharged your SMS and Call balance for project - Acme &amp; Sons by 20.5\u{00A0}USD. Your current balance is 33\u{00A0}USD.{billed_through}");
        assert!(emails[0].1.contains(&told), "{told}: {}", emails[0].1);
        assert_eq!(
            emails[0].1.contains("It is billed through"),
            billed == Billed::ThroughAwsMarketplace
        );
        let slack = world.operator_slack_texts(1).await?;
        assert!(slack[0].contains("*Recharge Type:* Manual"), "{}", slack[0]);
    }
    Ok(())
}

/// A message that finds the balance used up while somebody recharges it by hand waits for that
/// recharge, and goes out on what it added: the card is charged once, not by Auto Recharge too.
#[tokio::test]
async fn a_message_during_a_recharge_by_hand_charges_nothing() -> TestResult {
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };
    world.payments.is_held.store(true, Ordering::SeqCst);

    let message = async {
        while world.payments.tries() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        world.sms().await
    };
    let (recharged, sent, ()) =
        tokio::join!(world.recharge(40.0), message, world.charge_once_asked(1));
    sent?;

    assert_eq!(recharged?, 4000);
    assert_eq!(world.auto_recharge.asked.load(Ordering::SeqCst), 1);
    assert_eq!(world.payments.tries(), 1, "charged once");
    assert_eq!(world.sent(), 1);
    assert_eq!(world.balance().await?, 4000 - SMS_COST_CENTS);
    Ok(())
}

/// Whoever recharges by hand, or saves Auto Recharge while the balance is low, reads there why the
/// payment failed and where to change the card. Nothing is added, nobody else is told, and Auto
/// Recharge does not wait an hour for it: the next message tries the card itself.
#[tokio::test]
async fn whoever_asked_reads_why_the_recharge_failed_and_nobody_else_is_told() -> TestResult {
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };
    let as_it_is = AutoRechargeChange::default();
    let refused = |words: &str| Err(DbError::BadData(words.to_string()));

    *world.payments.declines.lock() = Some(DECLINED.to_string());
    let declined = "Your payment could not be completed: Your card was declined. Please update your payment method in Project Settings > Billing and Invoices > Billing and try again.";
    assert_eq!(world.recharge(20.0).await, refused(declined));
    assert_eq!(world.save(as_it_is).await, refused(declined));
    assert_eq!(world.payments.tries(), 2);

    *world.payments.has_payment_method.lock() = false;
    assert_eq!(
        world.recharge(20.0).await,
        refused(NO_PAYMENT_METHODS_MESSAGE)
    );
    assert_eq!(
        world.save(as_it_is).await,
        refused(NO_PAYMENT_METHODS_MESSAGE)
    );
    assert_eq!(world.payments.tries(), 2);
    let nobody = &world.auto_recharge.inner;
    assert_eq!(
        nobody.recharge_balance(Uuid::new_v4(), 20.0).await,
        refused("Project not found")
    );

    assert_eq!(world.balance().await?, 0);
    assert_eq!(world.failure_remembered().await?, None);
    assert!(world.owner_emails().is_empty());
    assert!(world.owed().await?.is_empty());
    assert!(!world.owner_notice_flags().await?.1);

    *world.payments.declines.lock() = None;
    *world.payments.has_payment_method.lock() = true;
    world.sms().await?;
    assert_eq!(world.sent(), 1);
    assert_eq!(world.balance().await?, 2500 - SMS_COST_CENTS);
    Ok(())
}

/// Saving Auto Recharge recharges a balance below what is saved, at once and by what is saved,
/// also when a charge failed within the hour. Two saves at once charge once, a balance at it is
/// left alone, and the owners are not emailed about what one of them just saved.
#[tokio::test]
async fn saving_auto_recharge_recharges_a_low_balance_once_and_at_once() -> TestResult {
    let Some(world) = World::start(1500, Billed::OnItsCard).await? else {
        return Ok(());
    };
    // It recharges at 10 USD as it is, so nothing is due before the save.
    assert_eq!(world.save(AutoRechargeChange::default()).await?, 1500);
    world
        .cache
        .set(
            &SmsOrCallAutoRecharge::failure_key(world.project_id),
            "2026-12-24T10:00:00.000Z".to_string(),
            Duration::from_secs(3600),
        )
        .await?;
    *world.payments.charge_takes.lock() = Duration::from_millis(300);

    let change = AutoRechargeChange {
        recharge_by_in_usd: Some(50),
        when_balance_falls_to_in_usd: Some(20),
    };
    let (first, second) = tokio::join!(world.save(change), world.save(change));

    assert_eq!((first?, second?), (6500, 6500));
    let charged: Vec<f64> = world
        .payments
        .charged()
        .iter()
        .map(|charge| charge.amount_in_usd)
        .collect();
    assert_eq!(charged, vec![50.0], "charged once, by what is saved");
    assert_eq!(world.balance().await?, 6500);
    assert_eq!(world.failure_remembered().await?, None, "the card works");

    // A cloud marketplace bills it as asked for, too.
    sqlx::query(r#"UPDATE "Project" SET "billingMarketplace" = 'Azure' WHERE "_id" = $1"#)
        .bind(world.project_id)
        .execute(&world.pool)
        .await?;
    let change = AutoRechargeChange {
        recharge_by_in_usd: None,
        when_balance_falls_to_in_usd: Some(66),
    };
    assert_eq!(world.save(change).await?, 9000);
    let topped_up = world.payments.marketplace.lock().clone();
    assert_eq!(topped_up.len(), 1);
    assert!(!topped_up[0].is_automatic);
    assert_eq!(world.payments.tries(), 1);
    world.operator_slack_texts(2).await?;
    assert!(
        world.owner_emails().is_empty(),
        "{:?}",
        world.owner_emails()
    );
    Ok(())
}

/// A payment provider that keeps what it charged for credits the balance itself (#18233): nothing
/// is added a second time, and the owners and the operator read the balance it answers. It is
/// told which recharge is an amount that somebody chose.
#[tokio::test]
async fn a_balance_the_payment_provider_credited_is_not_credited_again() -> TestResult {
    let Some(world) = World::start(500, Billed::OnItsCard).await? else {
        return Ok(());
    };
    let credited = BalanceRecharged::Credited {
        amount_in_cents: 2000,
        balance_in_cents: 2550,
    };
    *world.payments.keeps_records.lock() = Some(Ok(credited));

    assert_eq!(world.recharge(20.0).await?, 2550);
    assert_eq!(world.save(AutoRechargeChange::default()).await?, 2550);

    assert_eq!(
        world.balance().await?,
        500,
        "it is the provider's to credit"
    );
    assert_eq!(*world.payments.fills_low_balance.lock(), vec![false, true]);
    let emails = world.owner_emails_sent(1).await;
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert!(
        emails[0].1.contains("Your current balance is 25.5"),
        "{}",
        emails[0].1
    );
    let texts = world.operator_slack_texts(2).await?;
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(
        texts.iter().all(|text| text.contains("$25.50")),
        "{texts:?}"
    );
    Ok(())
}

/// A charge whose answer did not come is not said to have failed (#18233): whoever asked reads
/// what is known. Auto Recharge waits before it charges again, and the owners, who have nothing
/// to put right, are told nothing.
#[tokio::test]
async fn a_charge_whose_answer_did_not_come_is_not_said_to_have_failed() -> TestResult {
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };
    let words = "It is not known yet whether this payment went through.";
    let not_known = BillingError::PaymentOutcomeUnknown(words.to_string());
    *world.payments.keeps_records.lock() = Some(Err(not_known));
    let told = Err(DbError::ServiceUnavailable(words.to_string()));
    assert_eq!(world.recharge(20.0).await, told);
    assert_eq!(world.save(AutoRechargeChange::default()).await, told);
    assert_eq!(world.failure_remembered().await?, None);

    for _ in 0..2 {
        world.sms().await?;
    }
    assert_eq!(world.sent(), 0);
    assert!(world.failure_remembered().await?.is_some());
    // By hand, as it was saved, and by the first of the two messages.
    assert_eq!(world.payments.fills_low_balance.lock().len(), 3);
    assert!(world.owed().await?.is_empty());
    assert!(!world.owner_notice_flags().await?.1);
    assert_eq!(world.balance().await?, 0);
    Ok(())
}

/// So it is with a cloud marketplace: a recharge that was added to the balance with the charge is
/// not added again, and one of which nobody knows whether it went through is not said to have
/// failed (#18233).
#[tokio::test]
async fn a_marketplace_recharge_is_not_added_twice_nor_called_failed_too_early() -> TestResult {
    let Some(world) = World::start(500, Billed::ThroughAwsMarketplace).await? else {
        return Ok(());
    };
    let credited = BalanceRecharged::Credited {
        amount_in_cents: 2000,
        balance_in_cents: 2550,
    };
    *world.payments.keeps_records.lock() = Some(Ok(credited));
    assert_eq!(world.recharge(20.0).await?, 2550);
    assert_eq!(world.balance().await?, 500, "it was added with the charge");
    assert_eq!(world.owner_emails_sent(1).await.len(), 1);

    let words = "It is not known whether this recharge went through.";
    let not_known = BillingError::PaymentOutcomeUnknown(words.to_string());
    *world.payments.keeps_records.lock() = Some(Err(not_known));
    let told = Err(DbError::ServiceUnavailable(words.to_string()));
    assert_eq!(world.recharge(20.0).await, told);
    world.sms().await?;
    assert_eq!(world.payments.marketplace.lock().len(), 3);
    assert!(world.failure_remembered().await?.is_some());
    assert!(world.owed().await?.is_empty());
    assert!(!world.owner_notice_flags().await?.1);
    let emails = world.owner_emails();
    assert_eq!(emails.len(), 1, "{emails:?}");
    Ok(())
}

/// Failing cache / lock backend used to exercise every degraded error branch in
/// `SmsOrCallAutoRecharge` (`Debug`, `with_lock_timeouts`, lock timeout & backend error, cache
/// read/write/delete error, failing Slack, and `BadData` billing refusal wording).
struct FaultyCacheAndLock {
    lock_mode: AtomicUsize, // 0 = acquire returns Err, 1 = acquire returns None (held), 2 = acquire Ok + release Err
}

#[async_trait]
impl CacheBackend for FaultyCacheAndLock {
    async fn get(&self, _: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("cache get down".to_owned()))
    }
    async fn set(&self, _: &str, _: String, _: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache set down".to_owned()))
    }
    async fn delete(&self, _: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache del down".to_owned()))
    }
}

#[async_trait]
impl DistributedLock for FaultyCacheAndLock {
    async fn acquire(&self, key: &str, _: Duration) -> Result<Option<LockLease>, CacheError> {
        match self.lock_mode.load(Ordering::SeqCst) {
            0 => Err(CacheError::Backend("lock acquire down".to_owned())),
            1 => Ok(None),
            _ => Ok(Some(LockLease {
                key: key.to_owned(),
                token: "tok-1".to_owned(),
            })),
        }
    }
    async fn release(&self, _: &LockLease) -> Result<bool, CacheError> {
        Err(CacheError::Backend("lock release down".to_owned()))
    }
}

#[tokio::test]
async fn auto_recharge_degraded_lock_cache_missing_project_and_error_paths() -> TestResult {
    let Some(world) = World::start(0, Billed::OnItsCard).await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(world.pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let faulty = Arc::new(FaultyCacheAndLock {
        lock_mode: AtomicUsize::new(0),
    });
    let failing_slack = FakeProvider::start(StatusCode::BAD_REQUEST, "err").await?;
    let ar = SmsOrCallAutoRecharge::new(
        world.pool.clone(),
        Arc::clone(&service),
        Arc::clone(&world.payments) as Arc<dyn BillingProvider>,
        Arc::clone(&faulty) as Arc<dyn CacheBackend>,
        Arc::clone(&faulty) as Arc<dyn DistributedLock>,
    )
    .with_lock_timeouts(Duration::from_millis(50), Duration::from_millis(20))
    .with_operator_slack(
        Arc::new(SlackClient::new(failing_slack.base_url.clone(), false)),
        Some(format!("{}/hook", failing_slack.base_url)),
    );
    let dbg = format!("{ar:?}");
    assert!(dbg.contains("SmsOrCallAutoRecharge"));

    // 1. Missing project returns Ok(0)
    assert_eq!(ar.recharge_if_balance_is_low(Uuid::new_v4()).await?, 0);

    // 2. Lock acquire backend error -> returns current balance (0) without charging
    faulty.lock_mode.store(0, Ordering::SeqCst);
    assert_eq!(ar.recharge_if_balance_is_low(world.project_id).await?, 0);
    assert_eq!(world.payments.tries(), 0);

    // 3. Lock acquire held past acquire_timeout -> returns current balance (0) without charging
    faulty.lock_mode.store(1, Ordering::SeqCst);
    assert_eq!(ar.recharge_if_balance_is_low(world.project_id).await?, 0);
    assert_eq!(world.payments.tries(), 0);

    //    Nor does somebody who saves Auto Recharge: two saves could each charge the card.
    let saved = AutoRechargeChange::default();
    assert_eq!(ar.recharge_as_saved(world.project_id, &saved).await?, 0);
    assert_eq!(world.payments.tries(), 0);

    // 4. Lock acquire succeeds + release fails + cache get/set/delete fail + Slack webhook fails:
    //    recharge still succeeds and credits the project!
    faulty.lock_mode.store(2, Ordering::SeqCst);
    let new_bal = ar.recharge_if_balance_is_low(world.project_id).await?;
    assert_eq!(new_bal, 2500);

    //    Somebody who recharges by hand is charged without the lock: they asked for it once, and
    //    read whether it worked.
    faulty.lock_mode.store(1, Ordering::SeqCst);
    assert_eq!(ar.recharge_balance(world.project_id, 20.0).await?, 4500);
    faulty.lock_mode.store(2, Ordering::SeqCst);

    // 5. Lower balance again, set declined card + cache failures -> the owners are owed the news
    sqlx::query(r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = 0 WHERE "_id" = $1"#)
        .bind(world.project_id)
        .execute(&world.pool)
        .await?;
    *world.payments.declines.lock() = Some("Card rejected".to_owned());
    let decl = ar.recharge_if_balance_is_low(world.project_id).await;
    assert!(decl.is_err());
    assert_eq!(world.owed().await?.len(), 1);

    // 6. No payment methods returns Err(NoPaymentMethods)
    *world.payments.declines.lock() = None;
    *world.payments.has_payment_method.lock() = false;
    let no_pm = ar.recharge_if_balance_is_low(world.project_id).await;
    assert!(no_pm.is_err());

    // 7. Marketplace failure paths: BadData (shows exact detail) & non-BadData (fallback words)
    sqlx::query(
        r#"UPDATE "Project" SET "billingMarketplace" = 'AWS', "smsOrCallCurrentBalanceInUSDCents" = 0 WHERE "_id" = $1"#,
    )
    .bind(world.project_id)
    .execute(&world.pool)
    .await?;
    *world.payments.declines.lock() = Some("BADDATA:Marketplace entitlement inactive".to_owned());
    let mp_bad = ar.recharge_if_balance_is_low(world.project_id).await;
    assert!(mp_bad.is_err());
    *world.payments.declines.lock() = Some("upstream 503".to_owned());
    let mp_err = ar.recharge_if_balance_is_low(world.project_id).await;
    assert!(mp_err.is_err());

    Ok(())
}
