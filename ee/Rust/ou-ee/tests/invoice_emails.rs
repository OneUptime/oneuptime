//! The invoice of a project that has its invoices emailed, as Stripe tells of it, on a live
//! PostgreSQL (#18868): its emails are jobs of the queue before Stripe is told that this server
//! has the event, so a mail server or a database that is away for some minutes loses none. The
//! invoice of a balance that was recharged is emailed the same way.

#[path = "support/identity.rs"]
mod identity;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;
#[allow(dead_code)]
#[path = "support/stripe_invoices.rs"]
mod stripe_invoices;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use identity::Identities;
use ou_billing::{
    BalanceRecharge, BalanceRecharged, BillingError, BillingProvider, InvoiceCharge,
    InvoiceEmailOptions, MarketplaceBalanceType,
};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ee::billing::{
    build_pg_billing_router, sign_stripe_webhook_payload, EnterpriseBillingProvider,
    NotificationBillingMailer, PgBillingApiState, PgBillingStore, StripeBillingProvider,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::owed_emails::{send_queued_emails, SEND_OWED_EMAIL_JOB};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use stripe::{reply, MockStripe};
use stripe_invoices::{Lost, Step, StripeInvoices};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const WEBHOOK_SECRET: &str = "whsec_of_the_endpoint";

/// The queue takes no email.
const TAKES_NO_EMAIL: &str = r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_no_email"
    CHECK ("payload" ->> 'jobName' <> 'Email:SendOwed') NOT VALID"#;
const TAKES_EMAILS: &str = r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "takes_no_email""#;

/// The server's mail server: what it took, and whether it is away.
#[derive(Debug, Clone, Default)]
struct Outbox {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    is_away: Arc<AtomicBool>,
}

#[async_trait]
impl MailTransport for Outbox {
    fn provider_name(&self) -> &'static str {
        "Outbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.is_away.load(Ordering::SeqCst) {
            return Err(EmailError::Transport("nobody answers".to_string()));
        }
        self.sent.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Outbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// A server of OneUptime Cloud, and a project whose invoices are emailed to two addresses.
struct Cloud {
    _database: TestPgDatabase,
    pool: PgPool,
    project: Uuid,
    outbox: Outbox,
    mail: Arc<MailService>,
    api: Router,
}

impl Cloud {
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug",
                   "paymentProviderCustomerId", "financeAccountingEmail")
               VALUES ($1, 1, 'Acme', 'acme', 'cus_acme', 'books@acme.test, finance@acme.test')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "smtpHost",
                   "smtpPort", "smtpFromEmail", "smtpFromName")
               VALUES ($1, 1, 'Custom SMTP', 'smtp.cloud.test', 587, 'billing@cloud.test', 'Cloud')
               ON CONFLICT ("_id") DO UPDATE SET "emailServerType" = EXCLUDED."emailServerType",
                   "smtpHost" = EXCLUDED."smtpHost", "smtpPort" = EXCLUDED."smtpPort",
                   "smtpFromEmail" = EXCLUDED."smtpFromEmail",
                   "smtpFromName" = EXCLUDED."smtpFromName""#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;

        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor, PgServiceConfig::default()));
        let outbox = Outbox::default();
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(outbox.clone()),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://cloud.test/admin".to_string(),
        ));
        let stripe = MockStripe::default();
        let customer =
            json!({ "id": "cus_acme", "metadata": { "send_invoices_by_email": "true" } });
        let asked = (0..4).map(|_| reply(200, customer.clone())).collect();
        stripe.on("GET /customers/cus_acme", asked);
        let provider = StripeBillingProvider::new("sk_test_acme", Some(stripe.serve().await?))?;
        let state = PgBillingApiState::new(
            true,
            WEBHOOK_SECRET,
            Some(Arc::new(provider)),
            Arc::new(PgBillingStore::new(pool.clone())),
        )
        .with_mailer(Some(Arc::new(NotificationBillingMailer::new(Arc::clone(
            &mail,
        )))));
        Ok(Some(Self {
            _database: database,
            pool,
            project,
            outbox,
            mail,
            api: build_pg_billing_router(Arc::new(state), Identities::new().auth()),
        }))
    }

    /// Stripe tells the server of the project's new invoice: what it is answered.
    async fn is_told_of_an_invoice(&self) -> TestResult<StatusCode> {
        let invoice = json!({
            "id": "in_7", "number": "INV-7", "customer": "cus_acme", "amount_due": 9900,
            "currency": "usd", "created": 1_790_000_000,
        });
        let event = json!({
            "id": "evt_7", "type": "invoice.finalized", "data": { "object": invoice },
        });
        let body = event.to_string();
        let now = Utc::now().timestamp();
        let signature = sign_stripe_webhook_payload(body.as_bytes(), WEBHOOK_SECRET, now)?;
        let request = Request::post("/billing/webhook")
            .header("stripe-signature", signature)
            .body(Body::from(body))?;
        Ok(self.api.clone().oneshot(request).await?.status())
    }

    /// The emails that wait in the queue.
    async fn queued(&self) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#,
        )
        .bind(SEND_OWED_EMAIL_JOB)
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn an_invoice_is_emailed_also_when_the_mail_server_was_away_as_stripe_told_of_it(
) -> TestResult {
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    cloud.outbox.is_away.store(true, Ordering::SeqCst);
    assert_eq!(cloud.is_told_of_an_invoice().await?, StatusCode::OK);
    let queued = cloud.queued().await?;
    assert_eq!(queued.len(), 2);
    // Each fails for now, so the queue tries it again.
    for email in &queued {
        assert!(cloud.mail.send_owed_email_of(email).await.is_err());
    }

    cloud.outbox.is_away.store(false, Ordering::SeqCst);
    assert_eq!(send_queued_emails(&cloud.pool, &cloud.mail).await?, 2);
    let mut sent = cloud.outbox.sent.lock().clone();
    sent.sort_by(|one, other| one.to.cmp(&other.to));
    let recipients: Vec<&str> = sent.iter().map(|email| email.to.as_str()).collect();
    assert_eq!(recipients, ["books@acme.test", "finance@acme.test"]);
    for email in &sent {
        assert_eq!(email.subject, "Invoice #INV-7 from OneUptime");
        assert!(email.html.contains("99.00 USD"), "{}", email.html);
    }
    Ok(())
}

/// Stripe sends an event again until it is told that the server has it.
#[tokio::test]
async fn stripe_is_to_tell_of_an_invoice_again_that_could_not_be_queued() -> TestResult {
    ou_testkit::trace_everything();
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    let faults = [
        (TAKES_NO_EMAIL, TAKES_EMAILS),
        // Whom the project has its invoices emailed to cannot be read.
        (
            r#"ALTER TABLE "Project" RENAME COLUMN "financeAccountingEmail" TO "away""#,
            r#"ALTER TABLE "Project" RENAME COLUMN "away" TO "financeAccountingEmail""#,
        ),
    ];
    for (begins, ends) in faults {
        sqlx::query(begins).execute(&cloud.pool).await?;
        let answered = cloud.is_told_of_an_invoice().await?;
        assert_eq!(answered, StatusCode::INTERNAL_SERVER_ERROR, "{begins}");
        assert!(cloud.queued().await?.is_empty(), "{begins}");
        sqlx::query(ends).execute(&cloud.pool).await?;
    }
    assert_eq!(cloud.is_told_of_an_invoice().await?, StatusCode::OK);
    assert_eq!(cloud.queued().await?.len(), 2);
    Ok(())
}

/// Somebody who recharges a balance has it once they paid, whatever becomes of the email with the
/// invoice. It goes to every address the project gives for its invoices, and a word among them
/// that is no address keeps it from none of the others.
#[tokio::test]
async fn a_recharge_is_added_whatever_becomes_of_the_email_of_its_invoice() -> TestResult {
    ou_testkit::trace_everything();
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    let stripe = StripeInvoices::default();
    let calls = StripeBillingProvider::new("sk_test_acme", Some(stripe.serve().await?))?
        .with_retry_scale_ms(1);
    let provider = EnterpriseBillingProvider::new(
        Arc::new(calls),
        cloud.pool.clone(),
        Some(Arc::new(NotificationBillingMailer::new(Arc::clone(
            &cloud.mail,
        )))),
        "https://cloud.test",
    );
    let project = cloud.project.to_string();
    let recharge = BalanceRecharge {
        project_id: &project,
        balance: MarketplaceBalanceType::Ai,
        charge: InvoiceCharge {
            customer_id: "cus_acme",
            item_text: "AI Balance Recharge",
            amount_in_usd: 20.0,
        },
        email: InvoiceEmailOptions {
            project_id: Some(&project),
            send_invoice_by_email: true,
            recipient_emails: &["books@acme.test", "accounting", "finance@acme.test"],
        },
        fills_low_balance: false,
    };
    let balance = |cents| -> Result<BalanceRecharged, BillingError> {
        Ok(BalanceRecharged::Credited {
            amount_in_cents: 2000,
            balance_in_cents: cents,
        })
    };

    assert_eq!(provider.recharge_balance(recharge).await, balance(2000));
    assert_eq!(send_queued_emails(&cloud.pool, &cloud.mail).await?, 2);
    let sent = cloud.outbox.sent.lock().clone();
    let mut recipients: Vec<&str> = sent.iter().map(|email| email.to.as_str()).collect();
    recipients.sort_unstable();
    assert_eq!(recipients, ["books@acme.test", "finance@acme.test"]);
    for email in &sent {
        assert!(email.html.contains("20.00 USD"), "{}", email.html);
    }

    sqlx::query(TAKES_NO_EMAIL).execute(&cloud.pool).await?;
    assert_eq!(provider.recharge_balance(recharge).await, balance(4000));
    sqlx::query(TAKES_EMAILS).execute(&cloud.pool).await?;
    // Stripe took the payment, and does not say what is on its invoice.
    stripe.loses(Step::Look, Lost::NotDone);
    assert_eq!(provider.recharge_balance(recharge).await, balance(6000));
    assert!(cloud.queued().await?.is_empty());
    Ok(())
}
