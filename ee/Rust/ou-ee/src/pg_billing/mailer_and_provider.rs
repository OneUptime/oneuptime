//! Enterprise billing mailer, SaaS marketing events, and EnterpriseBillingProvider.

use super::balance_recharges::BalanceRecharges;
use super::*;
use crate::billing::{
    BillingError, BillingProvider, BillingSubscription, ChangePlanOutcome, ChangePlanRequest,
    CustomerBusinessDetails, ExtendTrialRequest, Invoice, InvoiceCharge, InvoiceEmailOptions,
    InvoicePaymentResult, MarketplaceBalanceRecharge, MeteredPlanPrice, MeteredUsageWriteOptions,
    NewCustomer, PaymentIntentState, PaymentMethod, PlanSubscription, ResellerCouponRequest,
    StripeBillingProvider, StripeInvoiceEmailDetails, StripeWebhookEvent, SubscribeToMeteredPlan,
    SubscribeToPlan, SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus,
    SubscriptionStatusPage,
};
use crate::cloud_marketplace_adapters::PurchaseStatus;
use crate::marketplace::CloudMarketplaceKind;
use crate::pg_marketplace::PgMarketplaceStore;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_billing::{BalanceRecharge, BalanceRecharged};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::{should_block_private_addresses, EnvSource};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::saas_analytics::{
    BillingInvoicePaidReport, BillingSubscriptionEndedReport, SaasAnalytics,
};
use ou_notifications::email_address::to_email;
use ou_notifications::email_service::{
    EmailSendOptions, MailService, OutgoingEmail, ProviderMailTransports,
};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::owed_emails::OwedEmail;
use ou_notifications::smtp_egress::EgressPolicy;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Billing Mailer & Marketing Events
// ============================================================================

/// Outbound transactional email delivery for billing (invoices, overdue notices, recharge confirmations).
#[async_trait]
pub trait BillingMailer: Send + Sync + fmt::Debug {
    /// Renders `template` (e.g. `"Invoice.hbs"`, `"ProjectSubscriptionOverdue.hbs"`) and sends it.
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        project_id: Option<Uuid>,
    ) -> Result<(), String>;

    /// Has `template` sent to each of `recipients`, later when the mail server is away now. An
    /// error says that it does not come to that.
    async fn owe_template(
        &self,
        recipients: &[String],
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        project_id: Option<Uuid>,
    ) -> Result<(), String> {
        for recipient in recipients {
            self.send_template(recipient, subject, template, vars.clone(), project_id)
                .await?;
        }
        Ok(())
    }

    /// Emails `message` - HTML for the `SimpleMessage` info block - to `owner_id`, one of a
    /// project's owners, under `subject` (`ProjectService.sendOwnerEmail`).
    async fn send_owner_email(
        &self,
        recipient: &str,
        owner_id: Uuid,
        subject: &str,
        message: &str,
        project_id: Uuid,
    ) -> Result<(), String> {
        let _ = owner_id;
        self.send_template(
            recipient,
            subject,
            "SimpleMessage.hbs",
            simple_message_vars(subject, message),
            Some(project_id),
        )
        .await
    }
}

/// What the `SimpleMessage` template is filled in with: its title and its info block.
fn simple_message_vars(subject: &str, message: &str) -> Map<String, Value> {
    let mut vars = Map::new();
    vars.insert("subject".to_string(), Value::String(subject.to_string()));
    vars.insert("message".to_string(), Value::String(message.to_string()));
    vars
}

/// What `template` says with `vars`, under `subject` as it is written: a project's name in it is
/// never read as a template.
fn envelope_of(subject: &str, template: &str, vars: Map<String, Value>) -> EmailEnvelope {
    EmailEnvelope {
        subject: subject.to_string(),
        is_subject_literal: true,
        template_type: Some(template.to_string()),
        vars,
        ..EmailEnvelope::default()
    }
}

/// Production [`BillingMailer`] backed by `ou_notifications::email_service::MailService`.
pub struct NotificationBillingMailer {
    service: Arc<MailService>,
}

impl fmt::Debug for NotificationBillingMailer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NotificationBillingMailer { .. }")
    }
}

impl NotificationBillingMailer {
    /// Wraps `service`.
    pub fn new(service: Arc<MailService>) -> Self {
        Self { service }
    }

    /// Builds a production mailer over PostgreSQL `GlobalConfig` / `GLOBAL_EMAIL_*` settings,
    /// decrypting stored email credentials with `ENCRYPTION_SECRET` / `ENCRYPTION_SECRET_PREVIOUS`.
    pub fn from_env(
        pool: PgPool,
        env: &EnvSource,
        cache: Option<Arc<dyn CacheBackend>>,
        dashboard_url: &str,
    ) -> Self {
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig {
                encryption_secret: env.encryption_secret_or_default(),
                previous_encryption_secret: env.previous_encryption_secret(),
                ..PgServiceConfig::without_key()
            },
        ));
        Self::from_service(pg_service, env, cache, dashboard_url, None)
    }

    /// Builds a production mailer over an existing server [`PgService`] (carrying the server's
    /// real encryption keys, hooks, and emitters) and optional live [`EnterpriseFeatures`].
    pub fn from_service(
        pg_service: Arc<PgService>,
        env: &EnvSource,
        cache: Option<Arc<dyn CacheBackend>>,
        dashboard_url: &str,
        enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    ) -> Self {
        let mut warnings = Vec::new();
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
        let block_private = should_block_private_addresses(env, billing_enabled, &mut warnings);
        let cache_backend: Arc<dyn CacheBackend> =
            cache.unwrap_or_else(|| Arc::new(LocalCacheBackend::new(64)));
        let mut email_store = PgEmailStore::new(pg_service);
        if let Some(features) = enterprise_features {
            email_store = email_store.with_enterprise_features(features);
        }
        let store = Arc::new(email_store);
        let transports = Arc::new(ProviderMailTransports::new(
            cache_backend,
            EgressPolicy::new(block_private),
        ));
        let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
            .iter()
            .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
            .collect();
        let env_reading = read_server_email_environment(&values);
        let render_settings = EmailRenderSettings {
            branding: None,
            is_billing_enabled: billing_enabled,
            server_support_email: None,
            year: None,
        };
        let admin_url = format!("{}/admin", dashboard_url.trim_end_matches('/'));
        let service = MailService::new(store, transports, env_reading, render_settings, admin_url);
        Self::new(Arc::new(service))
    }
}

#[async_trait]
impl BillingMailer for NotificationBillingMailer {
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        project_id: Option<Uuid>,
    ) -> Result<(), String> {
        let email = OutgoingEmail {
            to_email: to_email(recipient)?,
            envelope: envelope_of(subject, template, vars),
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: project_id.map(|id| id.to_string()),
            ..EmailSendOptions::default()
        };
        self.service
            .send(&email, &options)
            .await
            .map_err(|e| e.to_string())
    }

    /// All of them are jobs of the queue then, or, on an error, none is. An address that is none
    /// is left out, as nobody can be written to there.
    async fn owe_template(
        &self,
        recipients: &[String],
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        project_id: Option<Uuid>,
    ) -> Result<(), String> {
        let envelope = envelope_of(subject, template, vars);
        let owed = |recipient: &String| match to_email(recipient) {
            Ok(to) => Some(OwedEmail {
                project_id: project_id.map(|id| id.to_string()),
                ..OwedEmail::new(to, envelope.clone())
            }),
            Err(error) => {
                tracing::error!("{template} is not emailed to one of its recipients: {error}");
                None
            }
        };
        let emails: Vec<OwedEmail> = recipients.iter().filter_map(owed).collect();
        self.service
            .owe_all(&emails)
            .await
            .map_err(|e| e.to_string())
    }

    async fn send_owner_email(
        &self,
        recipient: &str,
        owner_id: Uuid,
        subject: &str,
        message: &str,
        project_id: Uuid,
    ) -> Result<(), String> {
        let email = OutgoingEmail {
            to_email: to_email(recipient)?,
            envelope: envelope_of(
                subject,
                "SimpleMessage.hbs",
                simple_message_vars(subject, message),
            ),
            ..OutgoingEmail::default()
        };
        let mut options = EmailSendOptions {
            project_id: Some(project_id.to_string()),
            ..EmailSendOptions::default()
        };
        options.about.user_id = Some(owner_id.to_string());
        self.service
            .send(&email, &options)
            .await
            .map_err(|e| e.to_string())
    }
}

/// Formats and emails `Invoice.hbs` to `recipients` (or falls back to `details.customer_email`),
/// again when the mail server is away ([`BillingMailer::owe_template`]).
pub async fn send_invoice_email(
    mailer: &dyn BillingMailer,
    details: &StripeInvoiceEmailDetails,
    explicit_recipients: &[String],
    project_id: Option<Uuid>,
    dashboard_url: &str,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let recipients: Vec<String> = if !explicit_recipients.is_empty() {
        explicit_recipients.to_vec()
    } else if let Some(customer_email) = details.customer_email.as_deref() {
        parse_email_list(customer_email)
    } else {
        Vec::new()
    };
    if recipients.is_empty() {
        return Ok(());
    }

    let invoice_number = details.number.as_deref().unwrap_or(&details.id);
    let invoice_date = details
        .created
        .and_then(|ts| DateTime::from_timestamp(ts, 0))
        .unwrap_or(now)
        .format("%b %d, %Y")
        .to_string();
    let amount = format!(
        "{:.2} {}",
        details.amount_due as f64 / 100.0,
        details.currency.to_ascii_uppercase()
    );
    let mut vars = Map::new();
    vars.insert(
        "invoiceNumber".to_string(),
        Value::String(invoice_number.to_string()),
    );
    vars.insert("invoiceDate".to_string(), Value::String(invoice_date));
    vars.insert("amount".to_string(), Value::String(amount));
    if let Some(desc) = &details.description {
        vars.insert("description".to_string(), Value::String(desc.clone()));
    }
    if let Some(pdf) = &details.invoice_pdf {
        vars.insert("invoicePdfUrl".to_string(), Value::String(pdf.clone()));
    }
    let trimmed_base = dashboard_url.trim_end_matches('/');
    if let Some(pid) = project_id {
        if !trimmed_base.is_empty() {
            vars.insert(
                "dashboardLink".to_string(),
                Value::String(format!("{trimmed_base}/dashboard/{pid}/settings/billing")),
            );
            vars.insert(
                "usageLink".to_string(),
                Value::String(format!(
                    "{trimmed_base}/dashboard/{pid}/settings/usage-history"
                )),
            );
        }
    }

    let subject = format!("Invoice #{invoice_number} from OneUptime");
    mailer
        .owe_template(&recipients, &subject, "Invoice.hbs", vars, project_id)
        .await
}

/// Structured marketing event emitted by Stripe webhooks (`BillingMarketingEvents.ts`).
#[derive(Debug, Clone, PartialEq)]
pub enum BillingMarketingEvent {
    /// `invoice.paid` conversion event.
    InvoicePaid {
        /// Project ID if mapped from Stripe customer.
        project_id: Option<Uuid>,
        /// Stripe invoice ID.
        invoice_id: String,
        /// Stripe customer ID.
        customer_id: String,
        /// Amount paid in major currency units.
        amount: f64,
        /// Lowercase currency code.
        currency: String,
    },
    /// `customer.subscription.deleted` or `customer.subscription.updated` into `unpaid`/`incomplete_expired`.
    SubscriptionEnded {
        /// Project ID if mapped from Stripe customer.
        project_id: Option<Uuid>,
        /// Stripe subscription ID.
        subscription_id: String,
        /// Terminal Stripe status.
        status: String,
        /// Reason (`payment_failed` or `canceled`).
        reason: String,
    },
}

/// Sink receiving billing marketing events in the background (never fails the webhook).
#[async_trait]
pub trait MarketingEventSink: Send + Sync + fmt::Debug {
    /// Records one marketing event.
    async fn record(&self, event: BillingMarketingEvent);

    /// Reports a verified Stripe webhook event (`BillingMarketingEvents.report`).
    async fn report_stripe_webhook(
        &self,
        event: &StripeWebhookEvent,
        event_created: Option<i64>,
        project_id: Option<Uuid>,
    ) {
        let _ = event_created;
        if let Some(derived) = derive_marketing_event(event, project_id) {
            self.record(derived).await;
        }
    }
}

/// Default sink logging marketing events via `tracing`.
#[derive(Debug, Default, Clone, Copy)]
pub struct LoggingMarketingEventSink;

#[async_trait]
impl MarketingEventSink for LoggingMarketingEventSink {
    async fn record(&self, event: BillingMarketingEvent) {
        tracing::info!(?event, "Recorded billing marketing event");
    }
}

/// Returns whether a `customer.subscription.updated` event just transitioned a subscription
/// into a non-billing terminal status (`BillingMarketingEvents.hasJustStoppedBilling`).
pub fn has_just_stopped_billing(event: &StripeWebhookEvent) -> bool {
    let status = event.data["object"]["status"].as_str().unwrap_or_default();
    let prev = event.data["previous_attributes"]["status"].as_str();
    matches!(status, "unpaid" | "incomplete_expired")
        && prev.is_some_and(|p| !matches!(p, "canceled" | "unpaid" | "incomplete_expired"))
}

fn stripe_customer_id(val: &Value) -> Option<String> {
    val.as_str()
        .or_else(|| val["id"].as_str())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Production [`MarketingEventSink`] implementing Node's `BillingMarketingEvents`:
/// emits `server/first_payment` & `server/subscription_ended` to PostHog, queues outbound
/// `MarketingEvent` webhooks, and sends GA4 Measurement Protocol `purchase` conversions on
/// trial-ending first payments (`#14695`, `#15568`).
pub struct SaasBillingMarketingSink {
    pool: PgPool,
    plans: SubscriptionPlans,
    stripe: Option<Arc<StripeBillingProvider>>,
    analytics: Arc<SaasAnalytics>,
}

impl fmt::Debug for SaasBillingMarketingSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaasBillingMarketingSink")
            .field("has_stripe", &self.stripe.is_some())
            .finish_non_exhaustive()
    }
}

impl SaasBillingMarketingSink {
    /// Creates a new [`SaasBillingMarketingSink`].
    pub fn new(
        pool: PgPool,
        plans: SubscriptionPlans,
        stripe: Option<Arc<StripeBillingProvider>>,
        analytics: Arc<SaasAnalytics>,
    ) -> Self {
        Self {
            pool,
            plans,
            stripe,
            analytics,
        }
    }
}

#[async_trait]
impl MarketingEventSink for SaasBillingMarketingSink {
    async fn record(&self, event: BillingMarketingEvent) {
        tracing::info!(?event, "Recorded billing marketing event");
    }

    async fn report_stripe_webhook(
        &self,
        event: &StripeWebhookEvent,
        event_created: Option<i64>,
        _project_id: Option<Uuid>,
    ) {
        let obj = &event.data["object"];
        let fallback_ts = event_created.unwrap_or_else(|| Utc::now().timestamp());
        match event.event_type.as_str() {
            "invoice.paid" => {
                let (Some(invoice_id), Some(customer_id)) = (
                    obj["id"].as_str().filter(|s| !s.is_empty()),
                    stripe_customer_id(&obj["customer"]),
                ) else {
                    return;
                };
                let amount_paid_minor = obj["amount_paid"].as_i64().unwrap_or(0);
                if amount_paid_minor <= 0 {
                    return;
                }
                let paid_invoices = match self.stripe.as_deref() {
                    Some(stripe) => match stripe.list_paid_invoices(&customer_id).await {
                        Ok(list) => list,
                        Err(err) => {
                            tracing::error!(
                                event_id = %event.id,
                                error = %err,
                                "MarketingEvent: could not read Stripe invoices for first_payment"
                            );
                            return;
                        }
                    },
                    None => Vec::new(),
                };
                let paid_ts = obj["status_transitions"]["paid_at"]
                    .as_i64()
                    .unwrap_or(fallback_ts);
                let paid_at = DateTime::from_timestamp(paid_ts, 0).unwrap_or_else(Utc::now);
                let report = BillingInvoicePaidReport {
                    invoice_id: invoice_id.to_string(),
                    customer_id,
                    amount_paid_minor,
                    currency: obj["currency"].as_str().unwrap_or("usd").to_string(),
                    billing_reason: obj["billing_reason"].as_str().map(ToString::to_string),
                    invoice_created: obj["created"].as_i64().unwrap_or(fallback_ts),
                    paid_at,
                    customer_paid_invoices: paid_invoices,
                };
                self.analytics
                    .report_billing_first_payment(&self.pool, &self.plans, &report)
                    .await;
            }
            "customer.subscription.deleted" | "customer.subscription.updated"
                if event.event_type == "customer.subscription.deleted"
                    || has_just_stopped_billing(event) =>
            {
                let (Some(subscription_id), Some(customer_id)) = (
                    obj["id"].as_str().filter(|s| !s.is_empty()),
                    stripe_customer_id(&obj["customer"]),
                ) else {
                    return;
                };
                let (was_replaced, paid_invoices) = match self.stripe.as_deref() {
                    Some(stripe) => {
                        let replaced = match stripe
                            .was_subscription_replaced(&customer_id, subscription_id)
                            .await
                        {
                            Ok(flag) => flag,
                            Err(err) => {
                                tracing::error!(
                                    event_id = %event.id,
                                    error = %err,
                                    "MarketingEvent: could not read Stripe subscriptions for subscription_ended"
                                );
                                return;
                            }
                        };
                        let invoices = match stripe.list_paid_invoices(&customer_id).await {
                            Ok(list) => list,
                            Err(err) => {
                                tracing::error!(
                                    event_id = %event.id,
                                    error = %err,
                                    "MarketingEvent: could not read Stripe invoices for subscription_ended"
                                );
                                return;
                            }
                        };
                        (replaced, invoices)
                    }
                    None => (false, Vec::new()),
                };
                let plan_price_ids = obj["items"]["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item["price"]["id"].as_str().map(ToString::to_string))
                    .collect();
                let ended_ts = if event.event_type == "customer.subscription.deleted" {
                    obj["ended_at"]
                        .as_i64()
                        .or_else(|| obj["canceled_at"].as_i64())
                        .unwrap_or(fallback_ts)
                } else {
                    fallback_ts
                };
                let ended_at = DateTime::from_timestamp(ended_ts, 0).unwrap_or_else(Utc::now);
                let trial_ends_at = obj["trial_end"]
                    .as_i64()
                    .and_then(|ts| DateTime::from_timestamp(ts, 0));
                let report = BillingSubscriptionEndedReport {
                    subscription_id: subscription_id.to_string(),
                    customer_id,
                    status: obj["status"].as_str().unwrap_or_default().to_string(),
                    cancellation_reason: obj["cancellation_details"]["reason"]
                        .as_str()
                        .map(ToString::to_string),
                    plan_price_ids,
                    currency: obj["currency"].as_str().map(ToString::to_string),
                    trial_ends_at,
                    ended_at,
                    was_replaced,
                    customer_paid_invoices: paid_invoices,
                };
                self.analytics
                    .report_billing_subscription_ended(&self.pool, &self.plans, &report)
                    .await;
            }
            _ => {}
        }
    }
}

/// Derives a [`BillingMarketingEvent`] from a Stripe webhook event when applicable.
pub fn derive_marketing_event(
    event: &StripeWebhookEvent,
    project_id: Option<Uuid>,
) -> Option<BillingMarketingEvent> {
    let obj = &event.data["object"];
    match event.event_type.as_str() {
        "invoice.paid" => {
            let invoice_id = obj["id"].as_str()?.to_string();
            let customer_id = obj["customer"].as_str().unwrap_or_default().to_string();
            let amount_minor = obj["amount_paid"]
                .as_i64()
                .or_else(|| obj["amount_due"].as_i64())
                .unwrap_or(0);
            let currency = obj["currency"]
                .as_str()
                .unwrap_or("usd")
                .to_ascii_lowercase();
            Some(BillingMarketingEvent::InvoicePaid {
                project_id,
                invoice_id,
                customer_id,
                amount: amount_in_major_units(amount_minor, &currency),
                currency,
            })
        }
        "customer.subscription.deleted" => {
            let subscription_id = obj["id"].as_str()?.to_string();
            let status = obj["status"].as_str().unwrap_or("canceled").to_string();
            let reason = if status == "unpaid" {
                "payment_failed"
            } else {
                "canceled"
            }
            .to_string();
            Some(BillingMarketingEvent::SubscriptionEnded {
                project_id,
                subscription_id,
                status,
                reason,
            })
        }
        "customer.subscription.updated" => {
            let status = obj["status"].as_str()?;
            if !matches!(status, "unpaid" | "incomplete_expired") {
                return None;
            }
            let subscription_id = obj["id"].as_str()?.to_string();
            Some(BillingMarketingEvent::SubscriptionEnded {
                project_id,
                subscription_id,
                status: status.to_string(),
                reason: "payment_failed".to_string(),
            })
        }
        _ => None,
    }
}

// ============================================================================
// EnterpriseBillingProvider (Stripe + Cloud Marketplace + Invoice Emailing)
// ============================================================================

const PROJECT_NOT_CREATED: &str =
    "The project could not be created just now. Please try again in a few minutes.";

/// Enterprise [`BillingProvider`] composing [`StripeBillingProvider`], the record of what
/// prepaid balances are recharged with by card, [`PgMarketplaceStore`] (for cloud marketplace
/// balance recharges: AI & SMS/Call), and [`BillingMailer`] (for prepaid invoice emails when
/// `sendInvoicesByEmail` is enabled).
pub struct EnterpriseBillingProvider {
    stripe: Arc<StripeBillingProvider>,
    pool: PgPool,
    recharges: BalanceRecharges,
    marketplace: Arc<PgMarketplaceStore>,
    mailer: Option<Arc<dyn BillingMailer>>,
    dashboard_url: String,
}

impl fmt::Debug for EnterpriseBillingProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnterpriseBillingProvider")
            .field("has_mailer", &self.mailer.is_some())
            .finish_non_exhaustive()
    }
}

impl EnterpriseBillingProvider {
    /// Creates a new [`EnterpriseBillingProvider`].
    pub fn new(
        stripe: Arc<StripeBillingProvider>,
        pool: PgPool,
        mailer: Option<Arc<dyn BillingMailer>>,
        dashboard_url: impl Into<String>,
    ) -> Self {
        Self {
            stripe,
            recharges: BalanceRecharges::new(pool.clone(), None),
            marketplace: Arc::new(PgMarketplaceStore::new(pool.clone())),
            pool,
            mailer,
            dashboard_url: dashboard_url.into(),
        }
    }

    /// Lets Auto Recharge, which remembers a failed charge in `cache`, charge again once it is
    /// known what became of a recharge.
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.recharges.cache = Some(cache);
        self
    }

    /// Has the subscriptions made for a project ended soon, unless it names them by then: it is
    /// written after them, and the server may stop in between, or the database refuse it. Where
    /// that cannot be made sure of, they are ended at once and the project is not to be written.
    async fn end_unless_named(
        &self,
        project_id: Uuid,
        made: &PlanSubscription,
    ) -> Result<(), BillingError> {
        let to_end = SubscriptionsToEnd {
            project_id,
            subscription_ids: vec![
                made.subscription_id.clone(),
                made.metered_subscription_id.clone(),
            ],
            ended_by: EndedBy::NotCreated,
        };
        let queued = async {
            let mut conn = self.pool.acquire().await?;
            to_end.queue_on(&mut conn).await
        };
        let Err(error) = queued.await else {
            return Ok(());
        };
        tracing::error!(%project_id, %error, "A project could not be created: nothing would end its subscriptions if it failed later");
        for id in &to_end.subscription_ids {
            if let Err(error) = self.stripe.cancel_subscription(id).await {
                tracing::error!(%project_id, %error, "Subscription {id} is still open at the payment provider and has to be cancelled by hand");
            }
        }
        Err(BillingError::ServiceUnavailable(
            PROJECT_NOT_CREATED.to_string(),
        ))
    }

    /// Emails a paid invoice to those who get the project's invoices.
    async fn email_paid_invoice(&self, invoice_id: &str, email: InvoiceEmailOptions<'_>) {
        let asked_for = email.send_invoice_by_email;
        let Some(mailer) = self.mailer.as_deref().filter(|_| asked_for) else {
            return;
        };
        match self.stripe.get_invoice_email_details(invoice_id).await {
            Ok(details) => {
                let pid = email.project_id.and_then(|s| Uuid::parse_str(s).ok());
                let recipients: Vec<String> = email
                    .recipient_emails
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect();
                let owed = send_invoice_email(
                    mailer,
                    &details,
                    &recipients,
                    pid,
                    &self.dashboard_url,
                    Utc::now(),
                );
                if let Err(err) = owed.await {
                    tracing::error!("Paid prepaid invoice {invoice_id} is not emailed: {err}");
                }
            }
            Err(err) => tracing::error!(
                "Paid prepaid invoice {invoice_id} could not be fetched for emailing: {err}"
            ),
        }
    }
}

/// Why a project that `marketplace` pays for cannot be charged there now
/// (`MarketplaceChargeService.getInactivePurchaseMessage`).
fn inactive_purchase_message(marketplace: Option<CloudMarketplaceKind>) -> String {
    let name = marketplace.map_or("its cloud marketplace", CloudMarketplaceKind::display_name);
    format!(
        "This project is billed through {name}, and its subscription there is not active. Resolve it on {name}, then try again."
    )
}

#[async_trait]
impl BillingProvider for EnterpriseBillingProvider {
    async fn create_customer(&self, customer: NewCustomer<'_>) -> Result<String, BillingError> {
        self.stripe.create_customer(customer).await
    }

    async fn subscribe_to_plan(
        &self,
        request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        let project_id = Uuid::parse_str(request.project_id);
        let made = self.stripe.subscribe_to_plan(request).await?;
        if let Ok(project_id) = project_id {
            self.end_unless_named(project_id, &made).await?;
        }
        Ok(made)
    }

    async fn subscribe_to_metered_plan(
        &self,
        request: SubscribeToMeteredPlan<'_>,
    ) -> Result<ou_billing::MeteredSubscription, BillingError> {
        self.stripe.subscribe_to_metered_plan(request).await
    }

    async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError> {
        self.stripe.is_promo_code_valid(promo_code).await
    }

    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.stripe
            .change_plan(subscription_id, current_items, new_plan_price_id)
            .await
    }

    async fn change_quantity(
        &self,
        subscription_id: &str,
        quantity: u64,
        price_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .change_quantity(subscription_id, quantity, price_id)
            .await
    }

    async fn add_or_update_metered_pricing(
        &self,
        subscription_id: &str,
        plan: &MeteredPlanPrice,
        quantity: u64,
        options: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        self.stripe
            .add_or_update_metered_pricing(subscription_id, plan, quantity, options)
            .await
    }

    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError> {
        self.stripe.pay_invoice(invoice_id).await
    }

    async fn pay_invoice_with_options(
        &self,
        customer_id: &str,
        invoice_id: &str,
        can_surface_authentication_prompt: bool,
    ) -> Result<InvoicePaymentResult, BillingError> {
        self.stripe
            .pay_invoice_with_options(customer_id, invoice_id, can_surface_authentication_prompt)
            .await
    }

    async fn extend_trial(
        &self,
        subscription_id: &str,
        trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        self.stripe
            .extend_trial(subscription_id, trial_days, now_unix_secs)
            .await
    }

    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        self.stripe.cancel_subscription(subscription_id).await
    }

    async fn cancel_subscription_with_final_invoice(
        &self,
        subscription_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .cancel_subscription_with_final_invoice(subscription_id)
            .await
    }

    async fn get_customer_balance(&self, customer_id: &str) -> Result<i64, BillingError> {
        self.stripe.get_customer_balance(customer_id).await
    }

    async fn get_subscription_items(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        self.stripe.get_subscription_items(subscription_id).await
    }

    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.stripe.get_subscription(subscription_id).await
    }

    async fn get_subscription_status(
        &self,
        subscription_id: &str,
    ) -> Result<SubscriptionStatus, BillingError> {
        self.stripe.get_subscription_status(subscription_id).await
    }

    async fn list_subscription_statuses(
        &self,
        starting_after: Option<&str>,
        limit: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        self.stripe
            .list_subscription_statuses(starting_after, limit)
            .await
    }

    async fn get_payment_methods(
        &self,
        customer_id: &str,
    ) -> Result<Vec<PaymentMethod>, BillingError> {
        self.stripe.get_payment_methods(customer_id).await
    }

    async fn has_payment_methods(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.stripe.has_payment_methods(customer_id).await
    }

    async fn metered_billing_start(
        &self,
        customer_id: &str,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        self.stripe.metered_billing_start(customer_id, now).await
    }

    async fn set_default_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .set_default_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn make_payment_method_default(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .make_payment_method_default(customer_id, payment_method_id)
            .await
    }

    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        customer_id: &str,
    ) -> Result<Vec<String>, BillingError> {
        self.stripe
            .sync_subscription_payment_methods_with_customer_default(customer_id)
            .await
    }

    async fn delete_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .delete_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn get_setup_intent_secret(&self, customer_id: &str) -> Result<String, BillingError> {
        self.stripe.get_setup_intent_secret(customer_id).await
    }

    async fn get_invoices(&self, customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
        self.stripe.get_invoices(customer_id).await
    }

    async fn get_invoice(
        &self,
        customer_id: &str,
        invoice_id: &str,
    ) -> Result<Invoice, BillingError> {
        self.stripe.get_invoice(customer_id, invoice_id).await
    }

    async fn get_payment_intent(
        &self,
        payment_intent_id: &str,
    ) -> Result<PaymentIntentState, BillingError> {
        self.stripe.get_payment_intent(payment_intent_id).await
    }

    async fn should_send_invoices_by_email(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.stripe.should_send_invoices_by_email(customer_id).await
    }

    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        self.stripe.void_invoice(invoice_id).await
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.stripe
            .generate_invoice_and_charge_customer(charge)
            .await
    }

    async fn generate_invoice_and_charge_customer_with_email(
        &self,
        charge: InvoiceCharge<'_>,
        email: Option<InvoiceEmailOptions<'_>>,
    ) -> Result<(), BillingError> {
        let invoice_id = self.stripe.create_and_pay_prepaid_invoice(charge).await?;
        if let Some(email) = email {
            self.email_paid_invoice(&invoice_id, email).await;
        }
        Ok(())
    }

    async fn recharge_balance(
        &self,
        recharge: BalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        let paid = self.recharges.recharge(&self.stripe, &recharge).await?;
        self.email_paid_invoice(&paid.invoice_id, recharge.email)
            .await;
        Ok(paid.recharged)
    }

    async fn settle_balance_recharges(&self) -> Result<u64, BillingError> {
        self.recharges.settle_open(&self.stripe).await
    }

    async fn record_marketplace_balance_recharge(
        &self,
        recharge: MarketplaceBalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        if !recharge.amount_in_usd.is_finite() || recharge.amount_in_usd <= 0.0 {
            return Err(BillingError::BadData("Invalid amount".to_string()));
        }
        let project_id = Uuid::parse_str(recharge.project_id)
            .map_err(|_| BillingError::BadData("Invalid project ID".to_string()))?;
        let purchase = self
            .marketplace
            .purchase_of_project(project_id)
            .await
            .map_err(BillingError::Api)?;
        let marketplace = purchase.as_ref().map(|purchase| purchase.marketplace);
        let Some(purchase) =
            purchase.filter(|purchase| purchase.status == Some(PurchaseStatus::Active))
        else {
            return Err(BillingError::BadData(inactive_purchase_message(
                marketplace,
            )));
        };
        self.marketplace
            .recharge_balance(&purchase, project_id, recharge)
            .await
    }

    async fn change_plan_full(
        &self,
        request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        self.stripe.change_plan_full(request).await
    }

    async fn subscribe_after_a_purchase(
        &self,
        customer_id: &str,
        request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        self.stripe
            .subscribe_after_a_purchase(customer_id, request)
            .await
    }

    async fn extend_trial_to_date(
        &self,
        request: ExtendTrialRequest<'_>,
    ) -> Result<(), BillingError> {
        self.stripe.extend_trial_to_date(request).await
    }

    async fn update_customer_business_details(
        &self,
        details: CustomerBusinessDetails<'_>,
    ) -> Result<(), BillingError> {
        self.stripe.update_customer_business_details(details).await
    }

    async fn create_coupon(
        &self,
        coupon: ResellerCouponRequest<'_>,
    ) -> Result<String, BillingError> {
        self.stripe.create_coupon(coupon).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::InMemoryPgExecutor;
    use ou_notifications::email_settings::{EmailServer, MailTransportType};

    #[tokio::test]
    async fn notification_billing_mailer_blocks_private_smtp_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pg_service = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        ));
        let cloud_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let cloud_mailer = NotificationBillingMailer::from_service(
            Arc::clone(&pg_service),
            &cloud_env,
            None,
            "https://app.test",
            None,
        );
        assert!(
            format!("{:?}", cloud_mailer.service).contains("block_private_addresses: true"),
            "cloud NotificationBillingMailer must set block_private_addresses=true even when DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false"
        );
        for host in ["10.0.0.1", "192.168.1.10"] {
            let email = OutgoingEmail {
                to_email: "owner@acme.test".to_string(),
                envelope: EmailEnvelope {
                    subject: "Invoice".to_string(),
                    is_subject_literal: true,
                    body: Some("<p>hi</p>".to_string()),
                    ..EmailEnvelope::default()
                },
                ..OutgoingEmail::default()
            };
            let opts = EmailSendOptions {
                email_server: Some(EmailServer {
                    id: Some("smtp-1".to_string()),
                    transport_type: MailTransportType::Smtp,
                    host: Some(host.to_string()),
                    port: Some(2525),
                    from_email: "noreply@acme.test".to_string(),
                    from_name: "Acme".to_string(),
                    ..EmailServer::default()
                }),
                ..EmailSendOptions::default()
            };
            let err = cloud_mailer
                .service
                .send(&email, &opts)
                .await
                .err()
                .ok_or("expected private SMTP refusal")?;
            assert!(
                err.to_string().contains("private network address"),
                "expected private network refusal for {host}, got: {err}"
            );
        }

        let self_hosted_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let self_hosted_mailer = NotificationBillingMailer::from_service(
            pg_service,
            &self_hosted_env,
            None,
            "https://app.test",
            None,
        );
        assert!(
            format!("{:?}", self_hosted_mailer.service).contains("block_private_addresses: false"),
            "self-hosted NotificationBillingMailer must permit private addresses when both flags are false"
        );
        Ok(())
    }
}
