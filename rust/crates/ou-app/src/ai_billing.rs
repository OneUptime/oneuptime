//! Bridges [`ou_billing::BillingProvider`] (implemented by the Enterprise
//! Edition's Stripe provider) into [`ou_ai::billing::AiCreditCharger`] so
//! `POST /api/ai/recharge` and Auto Recharge charge real payment methods.

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::billing::{AiCreditCharger, ChargeError, CustomerCharge, NO_PAYMENT_METHODS_MESSAGE};
use ou_ai::notifications::{
    AiNotificationSender, HttpOperatorSlackSender, OperatorSlackMessage, OwnerEmailMessage,
};
use ou_billing::{
    BalanceRecharge, BalanceRecharged, BillingError, BillingProvider, InvoiceCharge,
    InvoiceEmailOptions, MarketplaceBalanceRecharge, MarketplaceBalanceType, BILLING_NOT_ENABLED,
};
use ou_db_pg::DbError;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Message shown to cardholders when Stripe requires 3DS / SCA action.
const REQUIRES_ACTION_MESSAGE: &str =
    "Your card requires additional authentication to complete this payment.";

/// [`AiCreditCharger`] backed by an Enterprise [`BillingProvider`].
#[derive(Debug, Clone)]
pub struct BillingProviderAiCreditCharger {
    provider: Arc<dyn BillingProvider>,
}

impl BillingProviderAiCreditCharger {
    /// Wraps `provider` so `AiBilling` can inspect payment methods and charge
    /// standalone prepaid invoices through it.
    pub fn new(provider: Arc<dyn BillingProvider>) -> Self {
        Self { provider }
    }
}

/// Maps a [`BillingError`] from the payment provider into [`ChargeError`] so
/// card/provider refusals surface as `ChargeError::Refused` (formatted for the
/// caller with guidance to update their payment method) while configuration or
/// availability errors stay structured `DbError`s.
pub fn map_billing_error(error: BillingError) -> ChargeError {
    match error {
        BillingError::NotEnabled => {
            ChargeError::Failed(DbError::BadData(BILLING_NOT_ENABLED.to_string()))
        }
        BillingError::BadData(message) | BillingError::InvalidInput(message) => {
            ChargeError::Failed(DbError::BadData(message))
        }
        BillingError::PaymentRequired(message) => {
            ChargeError::Failed(DbError::PaymentRequired(message))
        }
        BillingError::ServiceUnavailable(message)
        | BillingError::UsageWriteOutcomeUnknown(message) => {
            ChargeError::Failed(DbError::ServiceUnavailable(message))
        }
        BillingError::PaymentOutcomeUnknown(message) => ChargeError::OutcomeUnknown(message),
        BillingError::RequiresAction { .. } => {
            ChargeError::Refused(REQUIRES_ACTION_MESSAGE.to_string())
        }
        BillingError::StripeApi { message, .. }
        | BillingError::UsageWriteRefused { message, .. }
        | BillingError::Api(message) => ChargeError::Refused(message),
        BillingError::InvalidWebhookSignature(_)
        | BillingError::SubscriptionStatusCursorMissing { .. } => {
            ChargeError::Failed(DbError::Database(error.to_string()))
        }
    }
}

#[async_trait]
impl AiCreditCharger for BillingProviderAiCreditCharger {
    async fn record_marketplace_recharge(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
        is_automatic: bool,
    ) -> Result<BalanceRecharged, ChargeError> {
        let project_id_str = project_id.to_string();
        self.provider
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id: &project_id_str,
                balance_type: MarketplaceBalanceType::Ai,
                amount_in_usd,
                is_automatic,
            })
            .await
            .map_err(map_billing_error)
    }

    async fn has_payment_methods(&self, customer_id: Option<&str>) -> Result<bool, ChargeError> {
        let Some(customer_id) = customer_id.map(str::trim).filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        self.provider
            .has_payment_methods(customer_id)
            .await
            .map_err(map_billing_error)
    }

    async fn charge_customer(
        &self,
        charge: &CustomerCharge,
    ) -> Result<BalanceRecharged, ChargeError> {
        let Some(customer_id) = charge
            .customer_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return Err(ChargeError::Failed(DbError::BadData(
                NO_PAYMENT_METHODS_MESSAGE.to_string(),
            )));
        };
        let recipient_refs: Vec<&str> = charge
            .recipient_emails
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let project_id_str = charge.project_id.to_string();
        self.provider
            .recharge_balance(BalanceRecharge {
                project_id: &project_id_str,
                balance: MarketplaceBalanceType::Ai,
                charge: InvoiceCharge {
                    customer_id,
                    item_text: charge.item,
                    amount_in_usd: charge.amount_in_usd,
                },
                email: InvoiceEmailOptions {
                    send_invoice_by_email: charge.send_invoice_by_email,
                    recipient_emails: &recipient_refs,
                    project_id: Some(&project_id_str),
                },
                fills_low_balance: charge.fills_low_balance,
            })
            .await
            .map_err(map_billing_error)
    }
}

/// Bridges [`MailService`] into [`AiNotificationSender`] so AI low-balance,
/// credits-used-up, daily-limit, and failed-recharge owner emails deliver
/// through `ou-notifications` (`#13950`).
#[derive(Debug, Clone)]
pub struct MailServiceAiNotificationSender {
    mail: Arc<MailService>,
}

impl MailServiceAiNotificationSender {
    /// Wraps `mail` as an owner-email sender for `ou-ai`.
    pub fn new(mail: Arc<MailService>) -> Self {
        Self { mail }
    }
}

/// Builds the production [`AiNotificationSender`] combining SSRF-guarded
/// operator Slack webhook delivery with [`MailService`] owner emails (`#13950`).
pub fn build_ai_notifier(mail: Arc<MailService>) -> Arc<dyn AiNotificationSender> {
    let mailer: Arc<dyn AiNotificationSender> =
        Arc::new(MailServiceAiNotificationSender::new(mail));
    Arc::new(HttpOperatorSlackSender::new(Some(mailer)))
}

#[async_trait]
impl AiNotificationSender for MailServiceAiNotificationSender {
    async fn send_owner_email(&self, email: OwnerEmailMessage) -> Result<(), String> {
        let mut last_error: Option<String> = None;
        for recipient in &email.recipients {
            let to = recipient.email.trim();
            if to.is_empty() {
                continue;
            }
            let mut vars = Map::new();
            vars.insert("subject".to_string(), Value::String(email.subject.clone()));
            vars.insert("message".to_string(), Value::String(email.body.clone()));
            let envelope = EmailEnvelope {
                subject: email.subject.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                body: Some(email.body.clone()),
                language: None,
            };
            let outgoing = OutgoingEmail {
                to_email: to.to_string(),
                envelope,
                ..OutgoingEmail::default()
            };
            let options = EmailSendOptions {
                project_id: Some(email.project_id.to_string()),
                about: EmailAbout {
                    user_id: Some(recipient.user_id.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            if let Err(err) = self.mail.send(&outgoing, &options).await {
                tracing::warn!(
                    project_id = %email.project_id,
                    user_id = %recipient.user_id,
                    error = %err,
                    "failed to deliver AI owner email via MailService"
                );
                last_error = Some(err.to_string());
            }
        }
        match last_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn post_operator_slack(&self, _notice: OperatorSlackMessage) -> Result<(), String> {
        // Operator Slack posts are handled by the outer `HttpOperatorSlackSender`.
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use ou_ai::billing::{AiCreditCharger, CustomerCharge};
    use ou_billing::{
        BalanceRecharged, BillingError, BillingProvider, BillingSubscription, Invoice,
        InvoiceCharge, InvoiceEmailOptions, InvoicePaymentResult, MarketplaceBalanceRecharge,
        MarketplaceBalanceType, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
        NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
        SubscriptionItemSpec, SubscriptionStatus, SubscriptionStatusPage,
    };
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_notifications::email_service::{MailService, ProviderMailTransports};
    use ou_notifications::email_settings::read_server_email_environment;
    use ou_notifications::email_store::PgEmailStore;
    use ou_notifications::email_templates::EmailRenderSettings;
    use ou_notifications::smtp_egress::EgressPolicy;
    use sqlx::PgPool;
    use uuid::Uuid;

    use super::{build_ai_notifier, BillingProviderAiCreditCharger};

    /// The project, the balance, the amount in US dollars, and whether it recharged by itself.
    pub(crate) type RecordedMarketplaceCall = (String, MarketplaceBalanceType, f64, bool);
    type RecordedInvoiceCall = (String, String, f64, bool, Vec<String>);

    /// A payment provider that charges everything and keeps what it charged.
    #[derive(Debug, Default)]
    pub(crate) struct RecordingBillingProvider {
        pub(crate) marketplace_calls: Mutex<Vec<RecordedMarketplaceCall>>,
        invoice_calls: Mutex<Vec<RecordedInvoiceCall>>,
    }

    #[async_trait]
    impl BillingProvider for RecordingBillingProvider {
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
        async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
            Err(BillingError::NotEnabled)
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
        async fn get_subscription_status(
            &self,
            _: &str,
        ) -> Result<SubscriptionStatus, BillingError> {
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
            Err(BillingError::NotEnabled)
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
            Ok(())
        }
        async fn generate_invoice_and_charge_customer_with_email(
            &self,
            charge: InvoiceCharge<'_>,
            email: Option<InvoiceEmailOptions<'_>>,
        ) -> Result<(), BillingError> {
            let (send_email, recipients) = match email {
                Some(opts) => (
                    opts.send_invoice_by_email,
                    opts.recipient_emails
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect(),
                ),
                None => (false, Vec::new()),
            };
            if let Ok(mut guard) = self.invoice_calls.lock() {
                guard.push((
                    charge.customer_id.to_string(),
                    charge.item_text.to_string(),
                    charge.amount_in_usd,
                    send_email,
                    recipients,
                ));
            }
            Ok(())
        }
        async fn record_marketplace_balance_recharge(
            &self,
            recharge: MarketplaceBalanceRecharge<'_>,
        ) -> Result<BalanceRecharged, BillingError> {
            if let Ok(mut guard) = self.marketplace_calls.lock() {
                guard.push((
                    recharge.project_id.to_string(),
                    recharge.balance_type,
                    recharge.amount_in_usd,
                    recharge.is_automatic,
                ));
            }
            Ok(BalanceRecharged::Charged)
        }
    }

    #[tokio::test]
    async fn charger_delegates_marketplace_and_invoice_email_options() {
        let provider = Arc::new(RecordingBillingProvider::default());
        let charger = BillingProviderAiCreditCharger::new(provider.clone());
        let project_id = Uuid::new_v4();

        let mp = charger
            .record_marketplace_recharge(project_id, 40.0, true)
            .await;
        assert_eq!(mp, Ok(BalanceRecharged::Charged));
        if let Ok(calls) = provider.marketplace_calls.lock() {
            assert_eq!(
                *calls,
                vec![(
                    project_id.to_string(),
                    MarketplaceBalanceType::Ai,
                    40.0,
                    true,
                )]
            );
        }

        let charge = CustomerCharge {
            project_id,
            customer_id: Some("cus_ai_1".to_string()),
            item: "AI Balance Recharge",
            amount_in_usd: 25.0,
            send_invoice_by_email: true,
            recipient_emails: vec!["billing@example.com".to_string()],
            fills_low_balance: false,
        };
        let inv = charger.charge_customer(&charge).await;
        assert!(inv.is_ok(), "{inv:?}");
        let recorded = provider.invoice_calls.lock().map(|g| g.clone());
        assert_eq!(
            recorded.ok(),
            Some(vec![(
                "cus_ai_1".to_string(),
                "AI Balance Recharge".to_string(),
                25.0,
                true,
                vec!["billing@example.com".to_string()],
            )])
        );
    }

    #[tokio::test]
    async fn ai_notifier_builds_with_mail_service() -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy("postgres://localhost/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig::default(),
        ));
        let mail = MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(ProviderMailTransports::new(
                Arc::new(LocalCacheBackend::new(32)),
                EgressPolicy::new(false),
            )),
            read_server_email_environment(&BTreeMap::new()),
            EmailRenderSettings {
                branding: None,
                is_billing_enabled: false,
                server_support_email: None,
                year: None,
            },
            "http://localhost/admin".to_string(),
        );
        let notifier = build_ai_notifier(Arc::new(mail));
        // Sending to an empty recipient list succeeds cleanly through the adapter.
        let res = notifier
            .send_owner_email(ou_ai::notifications::OwnerEmailMessage {
                project_id: Uuid::new_v4(),
                subject: "AI Credits Low".to_string(),
                body: "Please top up.".to_string(),
                is_html: false,
                recipients: Vec::new(),
            })
            .await;
        assert!(res.is_ok(), "{res:?}");
        Ok(())
    }
}
