//! The invoices of a project that has them emailed, on a live PostgreSQL (#18868): each is emailed
//! once, when Stripe finalizes it, or, for the invoice of a balance recharge, when it was paid
//! (#20894). The emails are jobs of the queue together with what they tell of, so a mail server or
//! a database that is away for some minutes loses none.

#[path = "support/identity.rs"]
mod identity;
#[allow(dead_code)]
#[path = "support/stripe_invoices.rs"]
mod stripe_invoices;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use identity::Identities;
use ou_billing::{
    BalanceRecharge, BalanceRecharged, BillingError, BillingProvider, InvoiceCharge,
    MarketplaceBalanceType,
};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ee::billing::{
    build_pg_billing_router, sign_stripe_webhook_payload, BillingMailer, EnterpriseBillingProvider,
    NotificationBillingMailer, PgBillingApiState, PgBillingStore, StripeBillingProvider,
};
use ou_notifications::email_service::MailService;
use ou_notifications::owed_emails::{send_queued_emails, SEND_OWED_EMAIL_JOB};
use ou_notifications::test_mail::TestMail;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use stripe_invoices::{Pays, StripeInvoices};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const WEBHOOK_SECRET: &str = "whsec_of_the_endpoint";

/// Somebody recharges by hand, and Auto Recharge does.
const BY_HAND_AND_BY_ITSELF: [bool; 2] = [false, true];

const BALANCES: [MarketplaceBalanceType; 2] = [
    MarketplaceBalanceType::Ai,
    MarketplaceBalanceType::SmsOrCall,
];

/// Why nothing about an email can be written down for a while, and how that ends.
const FAULTS: [(&str, &str); 2] = [
    // The queue takes no email.
    (
        r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_no_email"
            CHECK ("payload" ->> 'jobName' <> 'Email:SendOwed') NOT VALID"#,
        r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "takes_no_email""#,
    ),
    // Whom the project has its invoices emailed to cannot be read.
    (
        r#"ALTER TABLE "Project" RENAME COLUMN "financeAccountingEmail" TO "away""#,
        r#"ALTER TABLE "Project" RENAME COLUMN "away" TO "financeAccountingEmail""#,
    ),
];

/// A server of OneUptime Cloud, and a project whose invoices are emailed to two addresses. A word
/// among them is no address, and keeps no invoice from the others.
struct Cloud {
    _database: TestPgDatabase,
    pool: PgPool,
    project: Uuid,
    stripe: StripeInvoices,
    provider: Arc<EnterpriseBillingProvider>,
    inbox: TestMail,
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
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderCustomerId",
                   "sendInvoicesByEmail", "financeAccountingEmail")
               VALUES ($1, 1, 'Acme', 'acme', 'cus_acme', true,
                   'books@acme.test, accounting; finance@acme.test')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;

        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let inbox = TestMail::default();
        let mail = inbox.service(Arc::new(PgService::new(
            executor,
            PgServiceConfig::default(),
        )));
        let mailer: Arc<dyn BillingMailer> =
            Arc::new(NotificationBillingMailer::new(Arc::clone(&mail)));
        let stripe = StripeInvoices::default();
        let calls = StripeBillingProvider::new("sk_test_acme", Some(stripe.serve().await?))?
            .with_retry_scale_ms(1);
        let provider = Arc::new(EnterpriseBillingProvider::new(
            Arc::new(calls),
            pool.clone(),
            Some(Arc::clone(&mailer)),
            "https://cloud.test",
        ));
        let state = PgBillingApiState::new(
            true,
            WEBHOOK_SECRET,
            Some(Arc::clone(&provider) as Arc<dyn BillingProvider>),
            Arc::new(PgBillingStore::new(pool.clone())),
        )
        .with_mailer(Some(mailer));
        Ok(Some(Self {
            _database: database,
            pool,
            project,
            stripe,
            provider,
            inbox,
            mail,
            api: build_pg_billing_router(Arc::new(state), Identities::new().auth()),
        }))
    }

    /// Stripe tells the server that `event` happened to `invoice`: what it is answered.
    async fn is_told(&self, event: &str, invoice: &Value) -> TestResult<StatusCode> {
        let data = json!({ "object": invoice });
        let body = json!({ "id": "evt_7", "type": event, "data": data }).to_string();
        let now = Utc::now().timestamp();
        let signature = sign_stripe_webhook_payload(body.as_bytes(), WEBHOOK_SECRET, now)?;
        let request = Request::post("/billing/webhook")
            .header("stripe-signature", signature)
            .body(Body::from(body))?;
        Ok(self.api.clone().oneshot(request).await?.status())
    }

    /// Recharges a balance with $20.
    async fn recharge(
        &self,
        balance: MarketplaceBalanceType,
        fills_low_balance: bool,
    ) -> Result<BalanceRecharged, BillingError> {
        let recharge = BalanceRecharge {
            project_id: &self.project.to_string(),
            balance,
            charge: InvoiceCharge {
                customer_id: "cus_acme",
                item_text: "Balance Recharge",
                amount_in_usd: 20.0,
            },
            fills_low_balance,
        };
        self.provider.recharge_balance(recharge).await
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

    /// To whom each email went so far, and its subject, once all that wait are sent.
    async fn sent(&self) -> TestResult<Vec<(String, String)>> {
        send_queued_emails(&self.pool, &self.mail).await?;
        let mut sent = self.inbox.taken();
        sent.sort();
        Ok(sent)
    }
}

/// The invoice of the project's plan.
fn invoice_of_the_plan() -> Value {
    json!({
        "id": "in_7", "number": "INV-7", "customer": "cus_acme", "amount_due": 9900,
        "currency": "usd", "created": 1_790_000_000, "customer_email": "owner@acme.test",
        "metadata": {},
    })
}

/// The emails with the invoice `number` to `recipients`.
fn emails_with(number: &str, recipients: &[&str]) -> Vec<(String, String)> {
    let subject = format!("Invoice #{number} from OneUptime");
    let to = recipients.iter();
    to.map(|to| (to.to_string(), subject.clone())).collect()
}

#[tokio::test]
async fn an_invoice_is_emailed_also_when_the_mail_server_was_away_as_stripe_told_of_it(
) -> TestResult {
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    let invoice = invoice_of_the_plan();
    let answered = cloud.is_told("invoice.finalized", &invoice).await?;
    assert_eq!(answered, StatusCode::OK);
    let queued = cloud.queued().await?;
    assert_eq!(queued.len(), 2);
    // Each fails for now, so the queue tries it again.
    let recipients = ["books@acme.test", "finance@acme.test"];
    for address in recipients {
        cloud.inbox.refuse_address(address);
    }
    for email in &queued {
        assert!(cloud.mail.send_owed_email_of(email).await.is_err());
    }

    cloud.inbox.take_every_address();
    assert_eq!(cloud.sent().await?, emails_with("INV-7", &recipients));
    for body in cloud.inbox.bodies() {
        assert!(body.contains("99.00 USD"), "{body}");
    }
    // That it was paid is no reason to email it again.
    let answered = cloud.is_told("invoice.paid", &invoice).await?;
    assert_eq!(answered, StatusCode::OK);
    assert!(cloud.queued().await?.is_empty());
    Ok(())
}

/// Stripe sends an event again until it is told that the server has it.
#[tokio::test]
async fn stripe_is_to_tell_of_an_invoice_again_that_could_not_be_queued() -> TestResult {
    ou_testkit::trace_everything();
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    let invoice = invoice_of_the_plan();
    for (begins, ends) in FAULTS {
        sqlx::query(begins).execute(&cloud.pool).await?;
        let answered = cloud.is_told("invoice.finalized", &invoice).await?;
        assert_eq!(answered, StatusCode::INTERNAL_SERVER_ERROR, "{begins}");
        assert!(cloud.queued().await?.is_empty(), "{begins}");
        sqlx::query(ends).execute(&cloud.pool).await?;
    }
    // A transaction commit failure also tells Stripe to retry and leaves nothing queued.
    sqlx::query(
        r#"CREATE FUNCTION "fail_invoice_email_commit"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               RAISE EXCEPTION 'commit refused';
           END;
           $$"#,
    )
    .execute(&cloud.pool)
    .await?;
    sqlx::query(
        r#"CREATE CONSTRAINT TRIGGER "refuse_invoice_email_commit"
           AFTER INSERT ON "ou_jobs"
           DEFERRABLE INITIALLY DEFERRED
           FOR EACH ROW EXECUTE FUNCTION "fail_invoice_email_commit"()"#,
    )
    .execute(&cloud.pool)
    .await?;
    let answered = cloud.is_told("invoice.finalized", &invoice).await?;
    assert_eq!(answered, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(cloud.queued().await?.is_empty());
    sqlx::query(r#"DROP TRIGGER "refuse_invoice_email_commit" ON "ou_jobs""#)
        .execute(&cloud.pool)
        .await?;
    sqlx::query(r#"DROP FUNCTION "fail_invoice_email_commit"()"#)
        .execute(&cloud.pool)
        .await?;
    let answered = cloud.is_told("invoice.finalized", &invoice).await?;
    assert_eq!(answered, StatusCode::OK);
    assert_eq!(cloud.queued().await?.len(), 2);
    Ok(())
}

/// Stripe finalizes the invoice of a recharge before it takes the money, and tells of both. The
/// invoice is emailed once, also for a recharge that nobody asked for by hand.
#[tokio::test]
async fn the_invoice_of_a_recharge_is_emailed_once() -> TestResult {
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    let mut expected = Vec::new();
    for balance in BALANCES {
        for fills_low_balance in BY_HAND_AND_BY_ITSELF {
            let what = format!("{balance:?}, by itself: {fills_low_balance}");
            let recharged = cloud.recharge(balance, fills_low_balance).await;
            assert!(recharged.is_ok(), "{what}: {recharged:?}");
            let invoice = cloud.stripe.newest_invoice();
            for event in ["invoice.finalized", "invoice.paid", "invoice.paid"] {
                assert_eq!(cloud.is_told(event, &invoice).await?, StatusCode::OK);
            }
            let id = invoice["id"].as_str().ok_or("no invoice")?;
            expected.extend(emails_with(id, &["books@acme.test", "finance@acme.test"]));
            expected.sort();
            assert_eq!(cloud.sent().await?, expected, "{what}");
        }
    }
    for body in cloud.inbox.bodies() {
        assert!(body.contains("20.00 USD"), "{body}");
        let billing = format!("https://cloud.test/dashboard/{}/settings/", cloud.project);
        assert!(body.contains(&billing), "{body}");
    }
    Ok(())
}

/// A recharge that nobody paid is taken back, and its invoice with it: there is none to email.
#[tokio::test]
async fn the_invoice_of_a_recharge_that_was_not_paid_is_not_emailed() -> TestResult {
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    cloud.stripe.customer_pays(Pays::WithADeclinedCard);
    for balance in BALANCES {
        for fills_low_balance in BY_HAND_AND_BY_ITSELF {
            let refused = cloud.recharge(balance, fills_low_balance).await;
            assert!(refused.is_err(), "{refused:?}");
            let invoice = cloud.stripe.newest_invoice();
            assert_eq!(invoice["status"], "void");
            for event in ["invoice.finalized", "invoice.voided"] {
                assert_eq!(cloud.is_told(event, &invoice).await?, StatusCode::OK);
            }
            assert!(cloud.queued().await?.is_empty(), "{balance:?}");
        }
    }
    Ok(())
}

/// Somebody who recharges a balance has it once they paid, whatever becomes of the email with the
/// invoice.
#[tokio::test]
async fn a_recharge_is_added_whatever_becomes_of_the_email_of_its_invoice() -> TestResult {
    ou_testkit::trace_everything();
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    for (at, (begins, ends)) in FAULTS.into_iter().enumerate() {
        sqlx::query(begins).execute(&cloud.pool).await?;
        let recharged = cloud.recharge(MarketplaceBalanceType::Ai, false).await;
        let added = BalanceRecharged::Credited {
            amount_in_cents: 2000,
            balance_in_cents: 2000 * (at as i64 + 1),
        };
        assert_eq!(recharged, Ok(added), "{begins}");
        assert!(cloud.queued().await?.is_empty(), "{begins}");
        sqlx::query(ends).execute(&cloud.pool).await?;
    }
    Ok(())
}

/// A project that names nobody for its invoices has them sent to its own address at Stripe, and
/// one that does not want them emailed gets none.
#[tokio::test]
async fn an_invoice_goes_to_whom_the_project_wants_it_sent() -> TestResult {
    let cloud = ou_testkit::or_skip!(Cloud::new().await?);
    sqlx::query(r#"UPDATE "Project" SET "financeAccountingEmail" = NULL"#)
        .execute(&cloud.pool)
        .await?;
    let invoice = invoice_of_the_plan();
    let answered = cloud.is_told("invoice.finalized", &invoice).await?;
    assert_eq!(answered, StatusCode::OK);
    let recharged = cloud.recharge(MarketplaceBalanceType::Ai, false).await;
    assert!(recharged.is_ok(), "{recharged:?}");
    let invoice = cloud.stripe.newest_invoice();
    let id = invoice["id"].as_str().ok_or("no invoice")?;
    let mut expected = emails_with("INV-7", &["owner@acme.test"]);
    expected.extend(emails_with(id, &["owner@acme.test"]));
    expected.sort();
    assert_eq!(cloud.sent().await?, expected);

    sqlx::query(r#"UPDATE "Project" SET "sendInvoicesByEmail" = false"#)
        .execute(&cloud.pool)
        .await?;
    let recharged = cloud.recharge(MarketplaceBalanceType::Ai, false).await;
    assert!(recharged.is_ok(), "{recharged:?}");
    assert!(cloud.queued().await?.is_empty(), "false");
    Ok(())
}
