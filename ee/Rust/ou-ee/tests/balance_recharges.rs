//! A project's prepaid balances are recharged on a live PostgreSQL (#18233): by card, with a
//! stand-in for Stripe whose answers can be lost, and through a cloud marketplace. Whatever is
//! lost, and wherever the server ends, the customer is charged once, the balance gets what was
//! paid for, once, and the project is emailed the invoice of what was paid, once (#20894).

#[path = "support/identity.rs"]
mod identity;
#[path = "support/stripe_invoices.rs"]
mod stripe_invoices;
#[path = "support/waiting_statements.rs"]
mod waiting_statements;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use identity::Identities;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::store::pg::PgAiStore;
use ou_app::ai_billing::BillingProviderAiCreditCharger;
use ou_billing::{
    BalanceRecharge, BalanceRecharged, BillingError, BillingProvider, InvoiceCharge,
    MarketplaceBalanceRecharge, MarketplaceBalanceType,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ee::billing::{
    build_pg_billing_router, sign_stripe_webhook_payload, EnterpriseBillingProvider,
    NotificationBillingMailer, PgBillingApiState, PgBillingStore, StripeBillingProvider,
    SETTLE_BALANCE_RECHARGES_JOB,
};
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::pg_governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_notifications::email_service::MailService;
use ou_notifications::owed_emails::send_queued_emails;
use ou_notifications::sms_or_call_auto_recharge::SmsOrCallAutoRecharge;
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::DomainJobExecutor;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use stripe_invoices::{Lost, Pays, Step, StripeInvoices};
use tokio::sync::Semaphore;
use tower::ServiceExt;
use uuid::Uuid;
use waiting_statements::until_statements_wait;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const WEBHOOK_SECRET: &str = "whsec_of_the_endpoint";

const BALANCES: [MarketplaceBalanceType; 2] = [
    MarketplaceBalanceType::Ai,
    MarketplaceBalanceType::SmsOrCall,
];

/// What both balances of the project are at the start.
const AT_THE_START: i64 = 300;

/// A server of OneUptime Cloud, Stripe, and a project that pays by card and has its invoices
/// emailed to its accountants.
#[derive(Clone)]
struct World {
    pool: PgPool,
    stripe: StripeInvoices,
    provider: Arc<dyn BillingProvider>,
    cache: Arc<dyn CacheBackend>,
    /// The mail server, and what sends to it.
    inbox: TestMail,
    mail: Arc<MailService>,
    project: Uuid,
}

impl World {
    async fn on(pool: PgPool) -> TestResult<Self> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderCustomerId",
                   "aiCurrentBalanceInUSDCents", "smsOrCallCurrentBalanceInUSDCents",
                   "sendInvoicesByEmail", "financeAccountingEmail")
               VALUES ($1, 1, 'Acme', 'acme', 'cus_acme', $2, $2, true, 'books@acme.test')"#,
        )
        .bind(project)
        .bind(AT_THE_START)
        .execute(&pool)
        .await?;
        let stripe = StripeInvoices::default();
        let calls = StripeBillingProvider::new("sk_test_acme", Some(stripe.serve().await?))?
            .with_retry_scale_ms(1);
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let inbox = TestMail::default();
        let mail = inbox.service(Arc::new(PgService::new(
            executor,
            PgServiceConfig::default(),
        )));
        let mailer = NotificationBillingMailer::new(Arc::clone(&mail));
        let provider = EnterpriseBillingProvider::new(
            Arc::new(calls),
            pool.clone(),
            Some(Arc::new(mailer)),
            "https://cloud.test",
        )
        .with_cache(Arc::clone(&cache));
        Ok(Self {
            stripe,
            provider: Arc::new(provider),
            cache,
            inbox,
            mail,
            project,
            pool,
        })
    }

    /// The invoices that were emailed so far, in the order of their numbers.
    async fn emailed(&self) -> TestResult<Vec<String>> {
        send_queued_emails(&self.pool, &self.mail).await?;
        let mut emailed = Vec::new();
        for (to, subject) in self.inbox.taken() {
            assert_eq!(to, "books@acme.test");
            let number = subject.strip_prefix("Invoice #");
            let number = number.and_then(|rest| rest.strip_suffix(" from OneUptime"));
            emailed.push(number.ok_or(subject.clone())?.to_string());
        }
        emailed.sort();
        Ok(emailed)
    }

    async fn ask(
        &self,
        balance: MarketplaceBalanceType,
        usd: f64,
        fills_low_balance: bool,
    ) -> Result<BalanceRecharged, BillingError> {
        let project = self.project.to_string();
        let recharge = BalanceRecharge {
            project_id: &project,
            balance,
            charge: InvoiceCharge {
                customer_id: "cus_acme",
                item_text: "Balance Recharge",
                amount_in_usd: usd,
            },
            fills_low_balance,
        };
        self.provider.recharge_balance(recharge).await
    }

    /// Somebody recharges by hand.
    async fn recharge(
        &self,
        balance: MarketplaceBalanceType,
        usd: f64,
    ) -> Result<BalanceRecharged, BillingError> {
        self.ask(balance, usd, false).await
    }

    /// The job that finds out what became of the recharges that nobody has an answer for.
    async fn job(&self) -> Result<u64, String> {
        let words = |error: &dyn std::fmt::Display| error.to_string();
        let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))
            .map_err(|error| words(&error))?;
        let license = Arc::new(LicenseProvider::new(
            Arc::new(PgLicenseStore::new(self.pool.clone())),
            TrustedLicenseKeyRing::empty(),
        ));
        let sessions = PgSessionLengthStore::new(self.pool.clone());
        let recorder =
            PgAuditLogRecorder::new(self.pool.clone(), clickhouse.clone(), license.clone(), true);
        let context = EnterpriseJobContext::new(
            self.pool.clone(),
            None,
            EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
            license,
            Arc::new(SessionLengthProvider::new(Arc::new(sessions))),
            Arc::new(recorder),
            Arc::new(PgGovernanceStore::new(self.pool.clone(), clickhouse, None)),
            Some(Arc::clone(&self.provider)),
        );
        let name = SETTLE_BALANCE_RECHARGES_JOB;
        let job = enterprise_job_catalog().iter().find(|job| job.name == name);
        let job = job.ok_or("no such job")?;
        let run = WorkerJobContext::new(name, job.queue, json!({}), JobDeadline::none());
        let done = EnterpriseJobExecutor::new(Arc::new(context))
            .execute(job, &run)
            .await;
        done.map(|done| done.records_processed)
            .map_err(|error| words(&error))
    }

    /// Stripe tells this server that `invoice` was paid.
    async fn is_told_of(&self, invoice: &Value) -> TestResult<StatusCode> {
        let mailer = NotificationBillingMailer::new(Arc::clone(&self.mail));
        let state = PgBillingApiState::new(
            true,
            WEBHOOK_SECRET,
            None,
            Arc::new(PgBillingStore::new(self.pool.clone())),
        )
        .with_mailer(Some(Arc::new(mailer)))
        .with_cache(Some(Arc::clone(&self.cache)));
        let data = json!({ "object": invoice });
        let body = json!({ "id": "evt_1", "type": "invoice.paid", "data": data }).to_string();
        let now = Utc::now().timestamp();
        let signature = sign_stripe_webhook_payload(body.as_bytes(), WEBHOOK_SECRET, now)?;
        let request = Request::post("/billing/webhook")
            .header("stripe-signature", signature)
            .body(Body::from(body))?;
        let api = build_pg_billing_router(Arc::new(state), Identities::new().auth());
        Ok(api.oneshot(request).await?.status())
    }

    /// The project pays through a cloud marketplace from now on.
    async fn is_billed_by_a_marketplace(&self) -> TestResult {
        sqlx::query(r#"UPDATE "Project" SET "billingMarketplace" = 'AWS' WHERE _id = $1"#)
            .bind(self.project)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "MarketplaceSubscription"
                   (_id, version, "projectId", marketplace, "externalSubscriptionId", status)
               VALUES ($1, 1, $2, 'AWS', 'license-acme', 'Active')"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Somebody recharges by hand, and the marketplace bills it.
    async fn recharge_there(
        &self,
        balance: MarketplaceBalanceType,
        usd: f64,
    ) -> Result<BalanceRecharged, BillingError> {
        let recharge = MarketplaceBalanceRecharge {
            project_id: &self.project.to_string(),
            balance_type: balance,
            amount_in_usd: usd,
            is_automatic: false,
        };
        let provider = &self.provider;
        provider.record_marketplace_balance_recharge(recharge).await
    }

    /// What the marketplace is told to bill for a balance, in cents.
    async fn billed_for(&self, balance: MarketplaceBalanceType) -> TestResult<i64> {
        let cents = sqlx::query_scalar(
            r#"SELECT coalesce(sum("amountInUSD") * 100, 0)::bigint FROM "MarketplaceCharge"
                WHERE "projectId" = $1 AND "balanceType" = $2"#,
        )
        .bind(self.project)
        .bind(balance.as_str())
        .fetch_one(&self.pool)
        .await?;
        Ok(cents)
    }

    /// What was added to a balance since the start.
    async fn added_to(&self, balance: MarketplaceBalanceType) -> TestResult<i64> {
        let (ai, sms_or_call): (i32, i32) = sqlx::query_as(
            r#"SELECT "aiCurrentBalanceInUSDCents", "smsOrCallCurrentBalanceInUSDCents"
                 FROM "Project" WHERE _id = $1"#,
        )
        .bind(self.project)
        .fetch_one(&self.pool)
        .await?;
        let is_ai = balance == MarketplaceBalanceType::Ai;
        Ok(i64::from(if is_ai { ai } else { sms_or_call }) - AT_THE_START)
    }

    /// Whoever was busy with a recharge is not heard of any more.
    async fn ten_minutes_pass(&self) -> TestResult {
        sqlx::query(r#"UPDATE "ou_balance_recharges" SET "busy_until" = now()"#)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Lets the server end while it waits for Stripe's answer to the payment of $20, which
    /// Stripe has done.
    async fn ends_after_the_payment(&self, balance: MarketplaceBalanceType) -> TestResult {
        let never = Arc::new(Semaphore::new(0));
        self.stripe.take_asked();
        self.stripe.loses(Step::Pay, Lost::DoneAndKept(never));
        let world = self.clone();
        let recharge = tokio::spawn(async move { world.recharge(balance, 20.0).await });
        self.stripe.until_asked(Step::Pay).await?;
        recharge.abort();
        assert!(recharge.await.is_err(), "it was still waiting");
        self.stripe.answers_again();
        Ok(())
    }
}

/// What a recharge of `usd` answers that brings a balance to `added` cents above its start.
fn credited(usd: i64, added: i64) -> Result<BalanceRecharged, BillingError> {
    Ok(BalanceRecharged::Credited {
        amount_in_cents: usd * 100,
        balance_in_cents: AT_THE_START + added,
    })
}

fn says(answer: &Result<BalanceRecharged, BillingError>, words: &str) -> bool {
    matches!(answer, Err(error) if error.to_string().contains(words))
}

/// An answer is lost at each step, whether Stripe did it or not, and also when the server looks
/// what became of it. The customer pays when Stripe did the payment, and is told so, or that
/// nobody knows yet; otherwise nothing of the recharge can be charged later. The balance gets
/// what was paid, and the project its invoice, once the job has looked.
#[tokio::test]
async fn whatever_answer_is_lost_the_balance_gets_what_was_paid_for_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let mut paid = 0;
    for step in [Step::Make, Step::AddItem, Step::Finalize, Step::Pay] {
        for (lost, is_done) in [(Lost::NotDone, false), (Lost::Done, true)] {
            for is_looked_up in [true, false] {
                for balance in BALANCES {
                    let what = format!("{step:?} {lost:?}, {balance:?}, looked up: {is_looked_up}");
                    let before = world.added_to(balance).await?;
                    world.stripe.loses(step, lost.clone());
                    if !is_looked_up {
                        world.stripe.loses(Step::Look, Lost::NotDone);
                    }
                    let answer = world.recharge(balance, 20.0).await;
                    world.stripe.answers_again();

                    let is_paid = step == Step::Pay && is_done;
                    let may_be_paid = matches!(step, Step::Finalize | Step::Pay);
                    if is_paid && is_looked_up {
                        assert_eq!(answer, credited(20, before + 2000), "{what}");
                    } else if may_be_paid && !is_looked_up {
                        assert!(says(&answer, "it is not known yet"), "{what}: {answer:?}");
                    } else {
                        assert!(says(&answer, "nothing was charged"), "{what}: {answer:?}");
                    }

                    world.job().await?;
                    let now_paid = if is_paid { 2000 } else { 0 };
                    paid += now_paid;
                    assert_eq!(world.stripe.taken(), paid, "{what}");
                    assert_eq!(world.added_to(balance).await?, before + now_paid, "{what}");
                    let left = world.stripe.could_still_be_charged();
                    assert!(left.is_empty(), "{what}: {left:?}");
                    assert_eq!(world.job().await?, 0, "{what}: nothing is open any more");
                    assert_eq!(world.emailed().await?, world.stripe.paid(), "{what}");
                }
            }
        }
    }
    // The project was not harmed by any of it.
    let before = world.added_to(MarketplaceBalanceType::Ai).await?;
    let answer = world.recharge(MarketplaceBalanceType::Ai, 45.5).await;
    let expected = BalanceRecharged::Credited {
        amount_in_cents: 4550,
        balance_in_cents: AT_THE_START + before + 4550,
    };
    assert_eq!(answer, Ok(expected));
    Ok(())
}

/// The server ends after Stripe took the money. For some minutes the recharge is the ended
/// server's, and nothing is charged for another; Stripe's event adds it at once, and otherwise
/// the job or the next recharge finds it. Whoever hears of it after that adds nothing.
#[tokio::test]
async fn a_recharge_is_added_when_the_server_ended_after_the_payment() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    for balance in BALANCES {
        for (at, found_by) in ["the event", "the job", "the next recharge"]
            .iter()
            .enumerate()
        {
            let before = world.added_to(balance).await?;
            assert_eq!(before, 2000 * at as i64);
            let taken = world.stripe.taken();
            world.ends_after_the_payment(balance).await?;
            assert_eq!(world.job().await?, 0, "it may still be at work");
            let answer = world.recharge(balance, 20.0).await;
            assert!(says(&answer, "still under way"), "{answer:?}");
            assert_eq!(world.added_to(balance).await?, before);

            let invoice = world.stripe.newest_invoice();
            match *found_by {
                "the event" => assert_eq!(world.is_told_of(&invoice).await?, StatusCode::OK),
                "the job" => {
                    world.ten_minutes_pass().await?;
                    assert_eq!(world.job().await?, 1);
                }
                _ => {
                    world.ten_minutes_pass().await?;
                    let answer = world.recharge(balance, 20.0).await;
                    assert_eq!(answer, credited(20, before + 2000));
                }
            }
            assert_eq!(world.is_told_of(&invoice).await?, StatusCode::OK);
            world.ten_minutes_pass().await?;
            assert_eq!(world.job().await?, 0);
            assert_eq!(world.added_to(balance).await?, before + 2000, "{found_by}");
            assert_eq!(world.stripe.taken(), taken + 2000, "{found_by}");
            assert_eq!(world.emailed().await?, world.stripe.paid(), "{found_by}");
        }
    }
    assert!(world.stripe.could_still_be_charged().is_empty());
    Ok(())
}

/// Stripe may send an event twice, and at the same time as the job looks the recharge up or the
/// request that charged it has its answer.
#[tokio::test]
async fn the_same_payment_heard_of_from_all_sides_is_added_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let balance = MarketplaceBalanceType::SmsOrCall;
    world.ends_after_the_payment(balance).await?;
    world.ten_minutes_pass().await?;
    let invoice = world.stripe.newest_invoice();
    let (first, second, job, third) = tokio::join!(
        world.is_told_of(&invoice),
        world.is_told_of(&invoice),
        world.job(),
        world.is_told_of(&invoice),
    );
    assert_eq!([first?, second?, third?], [StatusCode::OK; 3]);
    assert!(job? <= 1);
    assert_eq!(world.added_to(balance).await?, 2000);

    // The event comes while the request still tries to find out what became of its payment.
    let told = Arc::new(Semaphore::new(0));
    world.stripe.take_asked();
    world.stripe.loses(Step::Pay, Lost::Done);
    let kept = Lost::DoneAndKept(Arc::clone(&told));
    world.stripe.loses(Step::Look, kept);
    let asking = world.clone();
    let recharge = tokio::spawn(async move { asking.recharge(balance, 20.0).await });
    world.stripe.until_asked(Step::Look).await?;
    let invoice = world.stripe.newest_invoice();
    assert_eq!(world.is_told_of(&invoice).await?, StatusCode::OK);
    assert_eq!(world.added_to(balance).await?, 4000);
    told.add_permits(1);
    assert_eq!(
        recharge.await?,
        credited(20, 4000),
        "it is told what it paid for"
    );
    assert_eq!(world.added_to(balance).await?, 4000);
    assert_eq!(world.stripe.taken(), 4000);
    assert_eq!(world.emailed().await?, world.stripe.paid());
    Ok(())
}

/// The job has found a recharge open, and Stripe's event adds it before the job takes it over. The
/// job leaves it alone.
#[tokio::test]
async fn a_recharge_that_is_added_before_the_job_comes_to_it_is_left_alone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    for balance in BALANCES {
        world.ends_after_the_payment(balance).await?;
        world.ten_minutes_pass().await?;
        let invoice = world.stripe.newest_invoice();
        // The event has the recharge and waits for its project. The job waits for the recharge.
        let mut elsewhere = world.pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "Project" FOR NO KEY UPDATE"#)
            .execute(&mut *elsewhere)
            .await?;
        let (told, settled, went) = tokio::join!(
            world.is_told_of(&invoice),
            async {
                until_statements_wait(&world.pool, 1).await?;
                TestResult::Ok(world.job().await?)
            },
            async {
                until_statements_wait(&world.pool, 2).await?;
                TestResult::Ok(elsewhere.commit().await?)
            },
        );
        went?;
        assert_eq!((told?, settled?), (StatusCode::OK, 0), "{balance:?}");
        assert_eq!(world.added_to(balance).await?, 2000, "{balance:?}");
    }
    assert_eq!(world.stripe.taken(), 4000);
    Ok(())
}

/// The database refuses to add what was paid for. Nobody is told that the payment failed, Stripe
/// is asked for its event again, and the first who can adds it.
#[tokio::test]
async fn what_the_database_could_not_add_is_added_later() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    for balance in BALANCES {
        let refuses = r#"ALTER TABLE "Project" ADD CONSTRAINT "not_now" CHECK
            ("aiCurrentBalanceInUSDCents" + "smsOrCallCurrentBalanceInUSDCents" < 2000) NOT VALID"#;
        sqlx::query(refuses).execute(&world.pool).await?;
        let answer = world.recharge(balance, 20.0).await;
        assert!(says(&answer, "Your payment went through"), "{answer:?}");
        let invoice = world.stripe.newest_invoice();
        assert_eq!(
            world.is_told_of(&invoice).await?,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let job = world.job().await;
        assert!(job.is_err_and(|error| error.contains("0 balance recharge(s) are settled, and 1")));
        assert_eq!(world.added_to(balance).await?, 0);

        sqlx::query(r#"ALTER TABLE "Project" DROP CONSTRAINT "not_now""#)
            .execute(&world.pool)
            .await?;
        if balance == MarketplaceBalanceType::Ai {
            assert_eq!(world.job().await?, 1);
        }
        assert_eq!(world.is_told_of(&invoice).await?, StatusCode::OK);
        assert_eq!(world.job().await?, 0);
        assert_eq!(world.added_to(balance).await?, 2000, "{balance:?}");
    }
    assert_eq!(world.stripe.taken(), 4000);
    Ok(())
}

/// Nobody knows whether a payment went through, and the database does not take back whose it is to
/// look that up. It stays with whoever charged it for its ten minutes: nobody is charged for
/// another meanwhile. After them the job adds it, once.
#[tokio::test]
async fn a_recharge_that_cannot_be_let_go_is_looked_up_after_ten_minutes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    for balance in BALANCES {
        let refuses = r#"ALTER TABLE "ou_balance_recharges" ADD CONSTRAINT "not_now"
            CHECK ("busy_until" > now()) NOT VALID"#;
        sqlx::query(refuses).execute(&world.pool).await?;
        let taken = world.stripe.taken();
        world.stripe.loses(Step::Pay, Lost::Done);
        world.stripe.loses(Step::Look, Lost::NotDone);
        let answer = world.recharge(balance, 20.0).await;
        assert!(says(&answer, "Please look at the balance"), "{answer:?}");
        world.stripe.answers_again();
        assert_eq!(world.job().await?, 0, "it is still somebody's to look up");
        let another = world.recharge(balance, 20.0).await;
        assert!(says(&another, "still under way"), "{another:?}");
        assert_eq!(world.added_to(balance).await?, 0);

        sqlx::query(r#"ALTER TABLE "ou_balance_recharges" DROP CONSTRAINT "not_now""#)
            .execute(&world.pool)
            .await?;
        world.ten_minutes_pass().await?;
        assert_eq!(world.job().await?, 1);
        assert_eq!(world.job().await?, 0);
        assert_eq!(world.added_to(balance).await?, 2000, "{balance:?}");
        assert_eq!(world.stripe.taken(), taken + 2000, "{balance:?}");
    }
    Ok(())
}

/// Whoever was told that nobody knows whether the payment went through tries again. When it had,
/// nothing is charged: the same amount, and one that only fills the balance up, count as paid by
/// it, and whoever wants another amount is told of it first.
#[tokio::test]
async fn whoever_tries_again_is_not_charged_for_the_same_recharge() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let balance = MarketplaceBalanceType::Ai;
    let mut added = 0;
    for (usd, fills_low_balance, is_told) in [
        (20.0, false, false),
        (50.0, true, false),
        (50.0, false, true),
    ] {
        world.stripe.loses(Step::Pay, Lost::Done);
        world.stripe.loses(Step::Look, Lost::NotDone);
        let first = world.recharge(balance, 20.0).await;
        assert!(says(&first, "Please look at the balance"), "{first:?}");
        // Stripe still does not answer: nothing is charged as long as it does not.
        world.stripe.loses(Step::List, Lost::NotDone);
        let second = world.ask(balance, usd, fills_low_balance).await;
        assert!(says(&second, "nothing was charged now"), "{second:?}");
        assert_eq!(world.added_to(balance).await?, added);

        world.stripe.answers_again();
        let third = world.ask(balance, usd, fills_low_balance).await;
        added += 2000;
        if is_told {
            assert!(
                says(
                    &third,
                    "An earlier payment of $20.00 for this balance went through"
                ),
                "{third:?}"
            );
        } else {
            assert_eq!(third, credited(20, added));
        }
        assert_eq!(world.added_to(balance).await?, added);
        assert_eq!(world.stripe.taken(), added);
    }
    // They know now, and still want it.
    assert_eq!(
        world.recharge(balance, 50.0).await,
        credited(50, added + 5000)
    );
    assert_eq!(world.stripe.taken(), added + 5000);
    Ok(())
}

/// One that was not paid does not keep anybody from trying again: what is left of it is taken
/// back first, its item too, which would be on the customer's next invoice.
#[tokio::test]
async fn an_unpaid_recharge_is_taken_back_before_the_next_is_charged() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let balance = MarketplaceBalanceType::SmsOrCall;
    for (at, step) in [Step::AddItem, Step::Finalize].into_iter().enumerate() {
        world.stripe.loses(step, Lost::Done);
        world.stripe.loses(Step::Look, Lost::NotDone);
        assert!(world.recharge(balance, 20.0).await.is_err());
        assert_eq!(world.stripe.could_still_be_charged().len(), 1);
        world.stripe.answers_again();
        let added = 3000 * (at as i64 + 1);
        assert_eq!(world.recharge(balance, 30.0).await, credited(30, added));
        assert!(world.stripe.could_still_be_charged().is_empty(), "{step:?}");
        assert_eq!(world.stripe.taken(), added);
    }
    // A draft that is deleted without an answer is gone all the same.
    world.stripe.loses(Step::AddItem, Lost::Done);
    world.stripe.loses(Step::Delete, Lost::Done);
    let answer = world.recharge(balance, 20.0).await;
    assert!(says(&answer, "nothing was charged"), "{answer:?}");
    assert!(world.stripe.could_still_be_charged().is_empty());
    world.stripe.answers_again();
    assert_eq!(world.job().await?, 0);
    // Stripe has never charged a customer that it does not have.
    sqlx::query(
        r#"INSERT INTO "ou_balance_recharges"
               ("id", "project_id", "balance", "amount_in_cents", "customer_id", "busy_until")
           VALUES ($1, $2, $3, 2000, 'cus_gone', now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(world.project)
    .bind(balance.as_str())
    .execute(&world.pool)
    .await?;
    assert_eq!(world.job().await?, 1);
    // Two at the same time: one is charged, and the other is told to wait or is charged after it.
    let (one, other) = tokio::join!(world.recharge(balance, 10.0), world.recharge(balance, 10.0));
    assert!(one.is_ok() || other.is_ok(), "{one:?}, {other:?}");
    assert_eq!(world.stripe.taken(), world.added_to(balance).await?);
    Ok(())
}

/// A declined card is what the customer reads, also when Stripe does not take the invoice back at
/// once: that is done later. One that the customer paid meanwhile on Stripe's own page is paid.
#[tokio::test]
async fn a_declined_card_leaves_nothing_that_is_charged_later() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let balance = MarketplaceBalanceType::SmsOrCall;
    let declined = Err(BillingError::StripeApi {
        status: 402,
        message: "Your card was declined.".to_string(),
    });
    world.stripe.customer_pays(Pays::WithADeclinedCard);
    for lost in [None, Some(Lost::Done)] {
        if let Some(lost) = lost {
            world.stripe.loses(Step::Void, lost);
        }
        assert_eq!(world.recharge(balance, 20.0).await, declined);
        assert!(world.stripe.could_still_be_charged().is_empty());
        assert_eq!(world.job().await?, 0);
    }

    world.stripe.loses(Step::Void, Lost::NotDone);
    assert_eq!(world.recharge(balance, 20.0).await, declined);
    assert_eq!(world.stripe.could_still_be_charged().len(), 1);
    let job = world.job().await;
    assert!(job.is_err_and(|error| error.contains("1 are not")));
    world.stripe.answers_again();
    assert_eq!(world.job().await?, 1);
    assert!(world.stripe.could_still_be_charged().is_empty());

    assert!(world.emailed().await?.is_empty(), "nothing was paid");
    world.stripe.customer_pays(Pays::OnStripesPage);
    assert_eq!(world.recharge(balance, 20.0).await, credited(20, 2000));
    assert_eq!(world.stripe.taken(), 2000);
    assert_eq!(world.emailed().await?, world.stripe.paid());
    Ok(())
}

/// A debit from a bank account is on its way for days. The balance has it at once, also when the
/// answer to it was lost, and Stripe's event that it arrived adds nothing.
#[tokio::test]
async fn a_bank_debit_is_added_when_it_is_on_its_way() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    world.stripe.customer_pays(Pays::FromABankAccount);
    for (at, lost) in [None, Some(Lost::Done)].into_iter().enumerate() {
        if let Some(lost) = lost {
            world.stripe.loses(Step::Pay, lost);
        }
        let added = 2000 * (at as i64 + 1);
        let answer = world.recharge(MarketplaceBalanceType::Ai, 20.0).await;
        assert_eq!(answer, credited(20, added));
        world.stripe.answers_again();
        let arrived = world.stripe.newest_invoice();
        assert_eq!(world.is_told_of(&arrived).await?, StatusCode::OK);
        assert_eq!(world.added_to(MarketplaceBalanceType::Ai).await?, added);
        assert_eq!(world.stripe.taken(), added);
        assert_eq!(world.emailed().await?, world.stripe.paid());
    }
    Ok(())
}

/// Auto Recharge waits an hour after a recharge that failed. When it is known what became of it,
/// paid or not, there is nothing left to wait for.
#[tokio::test]
async fn auto_recharge_does_not_wait_for_a_recharge_that_is_settled() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let keys = [
        RechargeGuard::failure_key(world.project),
        SmsOrCallAutoRecharge::failure_key(world.project),
    ];
    for lost in [Lost::NotDone, Lost::Done] {
        for (balance, key) in BALANCES.into_iter().zip(&keys) {
            world.stripe.loses(Step::Pay, lost.clone());
            world.stripe.loses(Step::Look, Lost::NotDone);
            assert!(world.ask(balance, 20.0, true).await.is_err());
            world.stripe.answers_again();
            for key in &keys {
                let hour = Duration::from_secs(3600);
                world
                    .cache
                    .set(key, "not known yet".to_string(), hour)
                    .await?;
            }
            assert_eq!(world.job().await?, 1);
            for other in &keys {
                let is_waited = world.cache.get(other).await?.is_some();
                assert_eq!(is_waited, other != key, "{lost:?}, {balance:?}");
            }
        }
    }
    Ok(())
}

/// The project is deleted before what was paid for could be added: there is no balance to add it
/// to, which the people who run the server read, once.
#[tokio::test]
async fn a_payment_for_a_deleted_project_is_reported_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    world
        .ends_after_the_payment(MarketplaceBalanceType::Ai)
        .await?;
    sqlx::query(r#"DELETE FROM "Project" WHERE _id = $1"#)
        .bind(world.project)
        .execute(&world.pool)
        .await?;
    world.ten_minutes_pass().await?;
    assert!(world
        .job()
        .await
        .is_err_and(|error| error.contains("1 are not")));
    assert_eq!(world.job().await?, 0);
    let invoice = world.stripe.newest_invoice();
    assert_eq!(world.is_told_of(&invoice).await?, StatusCode::OK);
    let is_credited: bool =
        sqlx::query_scalar(r#"SELECT "credited_at" IS NOT NULL FROM "ou_balance_recharges""#)
            .fetch_one(&world.pool)
            .await?;
    assert!(!is_credited);
    assert!(world.emailed().await?.is_empty());
    Ok(())
}

/// The invoice says what it was for, so that a server whose database was restored, and does not
/// know the recharge, adds it too, once. Other invoices, and those of projects that are not
/// here, add nothing.
#[tokio::test]
async fn a_paid_invoice_says_itself_what_it_was_for() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    for balance in BALANCES {
        world.ends_after_the_payment(balance).await?;
        sqlx::query(r#"DELETE FROM "ou_balance_recharges""#)
            .execute(&world.pool)
            .await?;
        let invoice = world.stripe.newest_invoice();
        let mut others = vec![json!({ "id": "in_plan", "customer": "cus_acme" })];
        for (name, value) in [
            ("rechargeId", "not an id".to_string()),
            ("projectId", Uuid::new_v4().to_string()),
            ("balance", "Plan".to_string()),
            ("amountInCents", "much".to_string()),
        ] {
            let mut other = invoice.clone();
            other["metadata"][name] = json!(value);
            others.push(other);
        }
        let mut discounted = invoice.clone();
        discounted["total_discount_amounts"] = json!([{ "amount": 500 }]);
        others.push(discounted);
        for other in others {
            assert_eq!(world.is_told_of(&other).await?, StatusCode::OK);
            assert_eq!(world.added_to(balance).await?, 0, "{other}");
        }
        for _ in 0..2 {
            assert_eq!(world.is_told_of(&invoice).await?, StatusCode::OK);
            assert_eq!(world.added_to(balance).await?, 2000, "{balance:?}");
        }
        assert_eq!(world.job().await?, 0);
        assert_eq!(world.emailed().await?, world.stripe.paid());
    }
    Ok(())
}

/// A prepaid balance has no discount: an invoice that has one adds nothing, also when it is paid
/// (#11862).
#[tokio::test]
async fn an_invoice_with_a_discount_adds_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let balance = MarketplaceBalanceType::Ai;
    world.stripe.loses(Step::Finalize, Lost::Done);
    world.stripe.loses(Step::Look, Lost::NotDone);
    assert!(world.recharge(balance, 20.0).await.is_err());
    world.stripe.answers_again();
    world.stripe.newest_has_a_discount_and_is_paid();
    assert_eq!(world.job().await?, 1);
    assert_eq!(world.added_to(balance).await?, 0);
    assert_eq!(world.job().await?, 0);
    Ok(())
}

/// Without the database nothing is charged, as nobody could say later what it was for.
#[tokio::test]
async fn nothing_is_charged_that_cannot_be_written_down() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let balance = MarketplaceBalanceType::Ai;
    let nobody = BalanceRecharge {
        project_id: "acme",
        balance,
        charge: InvoiceCharge {
            customer_id: "cus_acme",
            item_text: "Balance Recharge",
            amount_in_usd: 20.0,
        },
        fills_low_balance: false,
    };
    let answer = world.provider.recharge_balance(nobody).await;
    assert!(says(&answer, "Invalid project ID"), "{answer:?}");
    world.ends_after_the_payment(balance).await?;
    let invoice = world.stripe.newest_invoice();
    world.stripe.take_asked();

    world.pool.close().await;
    let answer = world.recharge(balance, 20.0).await;
    assert!(says(&answer, "nothing was charged"), "{answer:?}");
    assert!(world.job().await.is_err());
    assert!(world.stripe.take_asked().is_empty());
    let status = world.is_told_of(&invoice).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// What a cloud marketplace bills for a balance is added to it with the charge, and by nobody
/// else: whoever recharges, by hand or through the server's own parts, gets it once.
#[tokio::test]
async fn what_a_marketplace_bills_is_added_to_the_balance_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    world.is_billed_by_a_marketplace().await?;
    for balance in BALANCES {
        for cents in [2000, 4000] {
            let answer = world.recharge_there(balance, 20.0).await;
            assert_eq!(answer, credited(20, cents), "{balance:?}");
            assert_eq!(world.billed_for(balance).await?, cents, "{balance:?}");
            assert_eq!(world.added_to(balance).await?, cents, "{balance:?}");
        }
    }

    let executor = SqlxPgExecutor::new(world.pool.clone(), None);
    let service = Arc::new(PgService::new(
        Arc::new(executor),
        PgServiceConfig::default(),
    ));
    let locks = Arc::new(LocalCacheBackend::new(64));
    let charger = BillingProviderAiCreditCharger::new(Arc::clone(&world.provider));
    let ai = AiBilling::new(
        Arc::new(PgAiStore::new(world.pool.clone(), Arc::clone(&service))),
        RechargeGuard::new(Arc::clone(&world.cache), locks.clone()),
        true,
        Some(Arc::new(charger)),
    );
    let sms_or_call = SmsOrCallAutoRecharge::new(
        world.pool.clone(),
        service,
        Arc::clone(&world.provider),
        Arc::clone(&world.cache),
        locks,
    );
    let afterwards = AT_THE_START + 4000 + 3050;
    assert_eq!(ai.recharge_balance(world.project, 30.5).await?, afterwards);
    let balance = sms_or_call.recharge_balance(world.project, 30.5).await?;
    assert_eq!(i64::from(balance), afterwards);
    for balance in BALANCES {
        assert_eq!(world.billed_for(balance).await?, 7050, "{balance:?}");
        assert_eq!(world.added_to(balance).await?, 7050, "{balance:?}");
    }
    assert_eq!(world.stripe.taken(), 0, "no card is charged");
    Ok(())
}

/// What the database cannot add, or for a project that is gone, a marketplace does not bill.
#[tokio::test]
async fn a_marketplace_bills_nothing_that_could_not_be_added() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    world.is_billed_by_a_marketplace().await?;
    sqlx::query(
        r#"ALTER TABLE "Project" ADD CONSTRAINT "not_now" CHECK
           ("aiCurrentBalanceInUSDCents" + "smsOrCallCurrentBalanceInUSDCents" < 2000) NOT VALID"#,
    )
    .execute(&world.pool)
    .await?;
    for balance in BALANCES {
        let answer = world.recharge_there(balance, 20.0).await;
        assert!(says(&answer, "nothing was charged"), "{answer:?}");
        assert_eq!(world.billed_for(balance).await?, 0, "{balance:?}");
        assert_eq!(world.added_to(balance).await?, 0, "{balance:?}");
    }
    sqlx::query(r#"DELETE FROM "Project" WHERE _id = $1"#)
        .bind(world.project)
        .execute(&world.pool)
        .await?;
    for balance in BALANCES {
        let answer = world.recharge_there(balance, 20.0).await;
        assert!(says(&answer, "nothing was charged"), "{answer:?}");
        assert_eq!(world.billed_for(balance).await?, 0, "{balance:?}");
    }
    Ok(())
}

/// The server ends after it wrote the charge and before it raised the balance: nothing of the
/// recharge is left, and whoever asks for it again is billed once.
#[tokio::test]
async fn a_marketplace_bills_nothing_when_the_server_ends_in_between() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    world.is_billed_by_a_marketplace().await?;
    for balance in BALANCES {
        let mut other = world.pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "Project" WHERE _id = $1 FOR UPDATE"#)
            .bind(world.project)
            .execute(&mut *other)
            .await?;
        let asking = world.clone();
        let recharge = tokio::spawn(async move { asking.recharge_there(balance, 20.0).await });
        until_statements_wait(&world.pool, 1).await?;
        assert_eq!(world.billed_for(balance).await?, 0, "{balance:?}");
        recharge.abort();
        assert!(recharge.await.is_err(), "it was still waiting");
        other.rollback().await?;

        let answer = world.recharge_there(balance, 20.0).await;
        assert_eq!(answer, credited(20, 2000), "{balance:?}");
        assert_eq!(world.billed_for(balance).await?, 2000, "{balance:?}");
        assert_eq!(world.added_to(balance).await?, 2000, "{balance:?}");
    }
    Ok(())
}

/// The database is gone before it says whether it kept a recharge. It kept the charge and what
/// it adds, or neither, and whoever asked is told to look before they try again.
#[tokio::test]
async fn a_recharge_that_the_database_does_not_answer_for_is_not_called_failed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    world.is_billed_by_a_marketplace().await?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION is_gone() RETURNS trigger LANGUAGE plpgsql AS
               'BEGIN PERFORM pg_terminate_backend(pg_backend_pid()); RETURN NULL; END';
           CREATE CONSTRAINT TRIGGER "gone_when_it_is_kept" AFTER INSERT ON "MarketplaceCharge"
               DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION is_gone()"#,
    )
    .execute(&world.pool)
    .await?;
    for balance in BALANCES {
        let answer = world.recharge_there(balance, 20.0).await;
        let is_unknown = matches!(answer, Err(BillingError::PaymentOutcomeUnknown(_)));
        assert!(is_unknown, "{answer:?}");
        assert!(says(&answer, "look at the balance"), "{answer:?}");
        assert_eq!(world.billed_for(balance).await?, 0, "{balance:?}");
        assert_eq!(world.added_to(balance).await?, 0, "{balance:?}");
    }
    Ok(())
}

/// Projects are soft-deleted (`"deletedAt" = now()`), never hard-deleted: a paid recharge for a
/// soft-deleted project must not credit its AI or SMS/call balance, must return the deleted-project
/// error, must leave `credited_at` unset for refund follow-up, and must never email an invoice.
#[tokio::test]
async fn a_payment_for_a_soft_deleted_project_is_not_credited_or_emailed() -> TestResult {
    for balance in BALANCES {
        // 1. Direct recharge after the project is soft-deleted returns PAID_FOR_A_DELETED_PROJECT.
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::on(pool).await?;
        sqlx::query(r#"UPDATE "Project" SET "deletedAt" = now() WHERE _id = $1"#)
            .bind(world.project)
            .execute(&world.pool)
            .await?;
        let answer = world.recharge(balance, 20.0).await;
        assert!(
            matches!(
                &answer,
                Err(BillingError::BadData(msg)) if msg.contains("this project was deleted meanwhile")
            ),
            "{balance:?}: {answer:?}"
        );
        assert_eq!(world.added_to(balance).await?, 0, "{balance:?}");
        let is_credited: bool =
            sqlx::query_scalar(r#"SELECT "credited_at" IS NOT NULL FROM "ou_balance_recharges""#)
                .fetch_one(&world.pool)
                .await?;
        assert!(!is_credited, "{balance:?}");
        assert!(world.emailed().await?.is_empty(), "{balance:?}");

        // 2. Settlement job, invoice.paid webhook, and restored-DB FROM_ITS_INVOICE for a
        //    project soft-deleted after payment never credit or email.
        let (_db2, pool2) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world2 = World::on(pool2).await?;
        world2.ends_after_the_payment(balance).await?;
        sqlx::query(r#"UPDATE "Project" SET "deletedAt" = now() WHERE _id = $1"#)
            .bind(world2.project)
            .execute(&world2.pool)
            .await?;
        world2.ten_minutes_pass().await?;
        assert!(world2
            .job()
            .await
            .is_err_and(|error| error.contains("1 are not")));
        assert_eq!(world2.job().await?, 0, "{balance:?}");
        let invoice = world2.stripe.newest_invoice();
        assert_eq!(world2.is_told_of(&invoice).await?, StatusCode::OK);
        assert_eq!(world2.added_to(balance).await?, 0, "{balance:?}");
        let is_credited2: bool =
            sqlx::query_scalar(r#"SELECT "credited_at" IS NOT NULL FROM "ou_balance_recharges""#)
                .fetch_one(&world2.pool)
                .await?;
        assert!(!is_credited2, "{balance:?}");
        assert!(world2.emailed().await?.is_empty(), "{balance:?}");

        // Restored database without the recharge row: FROM_ITS_INVOICE must not insert for a
        // soft-deleted project.
        sqlx::query(r#"DELETE FROM "ou_balance_recharges""#)
            .execute(&world2.pool)
            .await?;
        assert_eq!(world2.is_told_of(&invoice).await?, StatusCode::OK);
        let count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_balance_recharges""#)
            .fetch_one(&world2.pool)
            .await?;
        assert_eq!(count, 0, "{balance:?}");
        assert_eq!(world2.added_to(balance).await?, 0, "{balance:?}");
        assert!(world2.emailed().await?.is_empty(), "{balance:?}");

        // 3. Marketplace recharge on a soft-deleted project refuses without billing or crediting.
        let (_db3, pool3) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world3 = World::on(pool3).await?;
        world3.is_billed_by_a_marketplace().await?;
        sqlx::query(r#"UPDATE "Project" SET "deletedAt" = now() WHERE _id = $1"#)
            .bind(world3.project)
            .execute(&world3.pool)
            .await?;
        let mp_answer = world3.recharge_there(balance, 20.0).await;
        assert!(says(&mp_answer, "nothing was charged"), "{mp_answer:?}");
        assert_eq!(world3.billed_for(balance).await?, 0, "{balance:?}");
        assert_eq!(world3.added_to(balance).await?, 0, "{balance:?}");
    }
    Ok(())
}

/// When no invoice mailer is wired, recharging a balance still credits the project cleanly.
#[tokio::test]
async fn balance_recharge_without_invoice_mailer_still_credits_balance() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderCustomerId",
               "aiCurrentBalanceInUSDCents", "smsOrCallCurrentBalanceInUSDCents",
               "sendInvoicesByEmail", "financeAccountingEmail")
           VALUES ($1, 1, 'NoMailer', 'nomailer', 'cus_nomailer', $2, $2, true, 'books@acme.test')"#,
    )
    .bind(project)
    .bind(AT_THE_START)
    .execute(&pool)
    .await?;
    let stripe = StripeInvoices::default();
    let calls = StripeBillingProvider::new("sk_test_nomailer", Some(stripe.serve().await?))?
        .with_retry_scale_ms(1);
    let provider =
        EnterpriseBillingProvider::new(Arc::new(calls), pool.clone(), None, "https://cloud.test");
    let pid = project.to_string();
    let answer = provider
        .recharge_balance(BalanceRecharge {
            project_id: &pid,
            balance: MarketplaceBalanceType::Ai,
            charge: InvoiceCharge {
                customer_id: "cus_nomailer",
                item_text: "Balance Recharge",
                amount_in_usd: 15.0,
            },
            fills_low_balance: false,
        })
        .await;
    assert_eq!(answer, credited(15, 1500));
    Ok(())
}
