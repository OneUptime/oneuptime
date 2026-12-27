//! What the projects' prepaid balances are recharged with by card (#18233). A recharge is written
//! down before the payment provider is asked to charge it, and once it is known to be paid it is
//! added to its balance, one time, in the transaction that writes down that it was. The same
//! transaction has its invoice emailed (#20894).
//!
//! - It may be known from the payment itself, from Stripe's `invoice.paid`, or from its invoice,
//!   which is looked up when an answer did not come or this server ended in between: by a job
//!   ([`SETTLE_BALANCE_RECHARGES_JOB`]), or by the next recharge of the same balance.
//! - One recharge of a balance is open at a time, and nothing is charged for another meanwhile.

use super::invoice_emails::{EmailedInvoice, InvoiceEmails};
use super::parse_email_list;
use super::store_core::pg_billing_err;
use crate::billing::{BillingError, StripeBillingProvider};
use crate::server::or_logged;
use crate::stripe_api::id_of;
use crate::stripe_prepaid::{
    invoice_total_discount_in_cents, NotPaid, PrepaidCharge, Settled, NOTHING_CHARGED, RECHARGE_ID,
};
use chrono::{DateTime, Utc};
use ou_ai::billing::RechargeGuard;
use ou_ai::store::pg::add_ai_credits;
use ou_billing::{BalanceRecharge, BalanceRecharged, MarketplaceBalanceType};
use ou_cache::CacheBackend;
use ou_notifications::sms_or_call_auto_recharge::{add_sms_or_call_balance, SmsOrCallAutoRecharge};
use ou_runtime::job_places::WaitsOutside;
use serde_json::Value;
use sqlx::{Connection, PgConnection, PgExecutor, PgPool};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The job that finds out what became of the recharges that nobody has an answer for.
pub const SETTLE_BALANCE_RECHARGES_JOB: &str = "PaymentProvider:SettleBalanceRecharges";

/// For how long a run of the job looks up one more: the next run has the rest.
const LOOKS_UP_FOR: Duration = Duration::from_secs(4 * 60);

/// What is said while an earlier recharge of the balance is open.
const UNDER_WAY: &str = "Another payment for this balance is still under way, so nothing was charged now. If it goes through, it is added to the balance by itself within a few minutes. Please look at the balance then, and try again if you still need to.";

/// What is said of a recharge that was paid when the database could not add it to the balance.
const PAID_NOT_ADDED: &str = "Your payment went through, but it could not be added to the balance yet. It is added by itself within a few minutes: please do not pay again.";

/// What is said of one whose project was deleted before it was added.
const PAID_FOR_A_DELETED_PROJECT: &str = "Your payment went through, but this project was deleted meanwhile. Please contact support to get it back.";

/// Whoever begins a recharge, or takes one over, has it for ten minutes, longer than Stripe is
/// waited for. After that another may look up what became of it.
const BEGIN: &str = r#"INSERT INTO "ou_balance_recharges"
       ("id", "project_id", "balance", "amount_in_cents", "customer_id", "busy_until")
VALUES ($1, $2, $3, $4, $5, now() + interval '10 minutes')
    ON CONFLICT DO NOTHING"#;

const TAKE_OVER: &str = r#"UPDATE "ou_balance_recharges"
   SET "busy_until" = now() + interval '10 minutes'
 WHERE "project_id" = $1 AND "balance" = $2 AND "settled_at" IS NULL AND "busy_until" <= now()
RETURNING "id", "amount_in_cents", "customer_id", "started_at""#;

/// Answers whether it was added to its balance meanwhile.
const LET_GO: &str = r#"UPDATE "ou_balance_recharges" SET "busy_until" = now() WHERE "id" = $1
RETURNING "credited_at" IS NOT NULL"#;

const OPEN: &str = r#"SELECT "project_id", "balance" FROM "ou_balance_recharges"
 WHERE "settled_at" IS NULL AND "busy_until" <= now() ORDER BY "started_at" LIMIT 100"#;

const TAKEN_BACK: &str = r#"UPDATE "ou_balance_recharges" SET "settled_at" = now()
 WHERE "id" = $1 AND "settled_at" IS NULL"#;

/// Also one that was thought to be taken back and is paid after all.
const CREDIT: &str = r#"UPDATE "ou_balance_recharges"
   SET "credited_at" = now(), "settled_at" = coalesce("settled_at", now()), "invoice_id" = $2
 WHERE "id" = $1 AND "credited_at" IS NULL
RETURNING "project_id", "balance", "amount_in_cents""#;

/// What a recharge added, and what its balance is now.
const CREDITED: &str = r#"SELECT r."amount_in_cents", coalesce(CASE r."balance"
       WHEN 'AI' THEN p."aiCurrentBalanceInUSDCents"
       ELSE p."smsOrCallCurrentBalanceInUSDCents" END, 0)::bigint
  FROM "ou_balance_recharges" r JOIN "Project" p ON p."_id" = r."project_id"
 WHERE r."id" = $1 AND p."deletedAt" IS NULL"#;

/// Whether a project has its invoices emailed, and to whom.
const INVOICES_BY_EMAIL: &str = r#"SELECT coalesce("sendInvoicesByEmail", false), "financeAccountingEmail"
  FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

const NOT_CREDITED: &str =
    r#"UPDATE "ou_balance_recharges" SET "credited_at" = NULL WHERE "id" = $1"#;

/// A recharge that this database does not know, as one that was restored may not, written down
/// from what its paid invoice says; none of a project that is not here.
const FROM_ITS_INVOICE: &str = r#"INSERT INTO "ou_balance_recharges"
       ("id", "project_id", "balance", "amount_in_cents", "customer_id", "busy_until", "settled_at")
SELECT $1, "_id", $3, $4, $5, now(), now() FROM "Project" WHERE "_id" = $2 AND "deletedAt" IS NULL
    ON CONFLICT DO NOTHING"#;

/// An open recharge that is this server's to look up.
struct Open {
    id: Uuid,
    amount_in_cents: i64,
    customer_id: String,
    started_at: DateTime<Utc>,
}

/// The recharges of the projects' balances.
pub(super) struct BalanceRecharges {
    pool: PgPool,
    /// Where Auto Recharge remembers that a recharge failed.
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    /// What emails the invoices.
    emails: Option<InvoiceEmails>,
}

impl BalanceRecharges {
    pub(super) fn new(
        pool: PgPool,
        cache: Option<Arc<dyn CacheBackend>>,
        emails: Option<InvoiceEmails>,
    ) -> Self {
        Self {
            pool,
            cache,
            emails,
        }
    }

    /// Charges a recharge, adds it to its balance, and answers what it added and what the balance
    /// is now.
    ///
    /// An earlier one that is open is looked up first. When it was paid it counts as this one, if
    /// it is of the same amount or this one only fills a low balance up: whoever was told that
    /// nobody knew whether it was paid is asking for it again. Otherwise they are told of it, and
    /// charged if they ask once more.
    pub(super) async fn recharge(
        &self,
        stripe: &StripeBillingProvider,
        wanted: &BalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        let project_id = Uuid::parse_str(wanted.project_id)
            .map_err(|_| BillingError::BadData("Invalid project ID".to_string()))?;
        let balance = wanted.balance.as_str();
        let cents = (wanted.charge.amount_in_usd * 100.0).round() as i64;
        let customer_id = wanted.charge.customer_id;
        let mut begun = self.begin(project_id, balance, cents, customer_id).await?;
        if begun.is_none() {
            let earlier = self.take_over(project_id, balance).await;
            if let Some(earlier) = earlier.map_err(not_begun)? {
                let settled = self.settle(stripe, project_id, balance, &earlier).await?;
                if let Some(recharged) = settled {
                    if wanted.fills_low_balance || earlier.amount_in_cents == cents {
                        return Ok(recharged);
                    }
                    let usd = earlier.amount_in_cents as f64 / 100.0;
                    return Err(BillingError::BadData(format!(
                        "An earlier payment of ${usd:.2} for this balance went through and was added just now, so nothing was charged this time. Look at the balance, and add more if you still need to."
                    )));
                }
            }
            begun = self.begin(project_id, balance, cents, customer_id).await?;
        }
        let id = begun.ok_or_else(|| BillingError::PaymentOutcomeUnknown(UNDER_WAY.to_string()))?;

        let amount_in_cents = cents.to_string();
        let prepaid = PrepaidCharge {
            id,
            charge: wanted.charge,
            metadata: &[
                ("metadata[projectId]", wanted.project_id),
                ("metadata[balance]", balance),
                ("metadata[amountInCents]", &amount_in_cents),
            ],
        };
        let NotPaid { why, is_taken_back } = match stripe.charge_prepaid(&prepaid).outside().await {
            Ok(invoice) => return self.add(id, &invoice).await,
            Err(not_paid) => not_paid,
        };
        if is_taken_back {
            self.taken_back(id).await;
            return Err(why);
        }
        // Stripe may have told this server meanwhile that it was paid.
        let is_added = self.let_go(id).await;
        let added = if is_added {
            let read = what_was_added(id, &self.pool).await;
            or_logged(read, "What a balance recharge added is not told").flatten()
        } else {
            None
        };
        added.ok_or(why)
    }

    /// Finds out what became of the open recharges that nobody is busy with, the oldest first, and
    /// answers how many it was known of. Fails while it is not known of all of them.
    pub(super) async fn settle_open(
        &self,
        stripe: &StripeBillingProvider,
    ) -> Result<u64, BillingError> {
        let open: Vec<(Uuid, String)> = sqlx::query_as(OPEN)
            .fetch_all(&self.pool)
            .await
            .map_err(pg_billing_err)?;
        let started = Instant::now();
        let in_time = |_: &&(Uuid, String)| started.elapsed() < LOOKS_UP_FOR;
        let (mut settled, mut still_open) = (0, 0);
        for (project_id, balance) in open.iter().take_while(in_time) {
            let taken = self.take_over(*project_id, balance).await;
            if let Some(recharge) = taken.map_err(pg_billing_err)? {
                match self.settle(stripe, *project_id, balance, &recharge).await {
                    Ok(_) => settled += 1,
                    Err(_) => still_open += 1,
                }
            }
        }
        if still_open > 0 {
            return Err(BillingError::Api(format!(
                "{settled} balance recharge(s) are settled, and {still_open} are not: they are looked up again"
            )));
        }
        Ok(settled)
    }

    /// Adds what Stripe says was paid (`invoice.paid`) to its balance, when `invoice` is a
    /// recharge's.
    pub(super) async fn credit_paid_invoice(&self, invoice: &Value) -> Result<(), sqlx::Error> {
        let said = |name: &str| invoice["metadata"][name].as_str();
        let id_in = |name: &str| said(name).and_then(|id| Uuid::parse_str(id).ok());
        let (Some(id), Some(invoice_id)) = (id_in(RECHARGE_ID), id_of(&invoice["id"])) else {
            return Ok(());
        };
        if invoice_total_discount_in_cents(invoice) > 0 {
            tracing::error!("Invoice {invoice_id} recharges a balance and is paid with a discount, which it must not have: nothing is added for it");
            return Ok(());
        }
        let balances = [
            MarketplaceBalanceType::Ai,
            MarketplaceBalanceType::SmsOrCall,
        ];
        let balance = said("balance").filter(|name| balances.iter().any(|b| b.as_str() == *name));
        let cents = said("amountInCents").and_then(|cents| cents.parse::<i64>().ok());
        if let (Some(project_id), Some(balance), Some(cents)) = (id_in("projectId"), balance, cents)
        {
            sqlx::query(FROM_ITS_INVOICE)
                .bind(id)
                .bind(project_id)
                .bind(balance)
                .bind(cents)
                .bind(id_of(&invoice["customer"]).unwrap_or_default())
                .execute(&self.pool)
                .await?;
        }
        self.credit(id, &EmailedInvoice::of(invoice_id, invoice))
            .await?;
        Ok(())
    }

    /// Writes a recharge down, before anything is charged; none while another one is open.
    async fn begin(
        &self,
        project_id: Uuid,
        balance: &str,
        amount_in_cents: i64,
        customer_id: &str,
    ) -> Result<Option<Uuid>, BillingError> {
        let id = Uuid::new_v4();
        let written = sqlx::query(BEGIN)
            .bind(id)
            .bind(project_id)
            .bind(balance)
            .bind(amount_in_cents)
            .bind(customer_id)
            .execute(&self.pool)
            .await
            .map_err(not_begun)?;
        Ok((written.rows_affected() == 1).then_some(id))
    }

    /// The open recharge of a balance, unless somebody is busy with it.
    async fn take_over(
        &self,
        project_id: Uuid,
        balance: &str,
    ) -> Result<Option<Open>, sqlx::Error> {
        let taken: Option<(Uuid, i64, String, DateTime<Utc>)> = sqlx::query_as(TAKE_OVER)
            .bind(project_id)
            .bind(balance)
            .fetch_optional(&self.pool)
            .await?;
        Ok(
            taken.map(|(id, amount_in_cents, customer_id, started_at)| Open {
                id,
                amount_in_cents,
                customer_id,
                started_at,
            }),
        )
    }

    /// Finds out what became of an open recharge: it is added to its balance when it was paid,
    /// and otherwise nothing of it is left that could be.
    async fn settle(
        &self,
        stripe: &StripeBillingProvider,
        project_id: Uuid,
        balance: &str,
        recharge: &Open,
    ) -> Result<Option<BalanceRecharged>, BillingError> {
        let looked_up = stripe
            .settle_prepaid(recharge.id, &recharge.customer_id, recharge.started_at)
            .outside()
            .await;
        match looked_up {
            Ok(Settled::Paid(invoice)) => self.add(recharge.id, &invoice).await.map(Some),
            Ok(Settled::TakenBack) => {
                self.taken_back(recharge.id).await;
                self.forget_failure(project_id, balance).await;
                Ok(None)
            }
            Err(error) => {
                tracing::error!(%error, "It is not known yet what became of balance recharge {}: it is looked up again", recharge.id);
                self.let_go(recharge.id).await;
                Err(BillingError::PaymentOutcomeUnknown(UNDER_WAY.to_string()))
            }
        }
    }

    /// Adds a paid recharge to its balance, for somebody who is told how that went.
    async fn add(
        &self,
        id: Uuid,
        invoice: &EmailedInvoice,
    ) -> Result<BalanceRecharged, BillingError> {
        let said = match self.credit(id, invoice).await {
            Ok(Some(recharged)) => return Ok(recharged),
            Ok(None) => BillingError::BadData(PAID_FOR_A_DELETED_PROJECT.to_string()),
            Err(error) => {
                tracing::error!(%error, "Invoice {} is paid, and could not be added to the balance it recharges: this is tried again", invoice.id);
                BillingError::PaymentOutcomeUnknown(PAID_NOT_ADDED.to_string())
            }
        };
        self.let_go(id).await;
        Err(said)
    }

    /// Adds a paid recharge to its balance and has its invoice emailed, unless that was done
    /// before, and answers what it added and what the balance is now; `None` without the recharge
    /// or its project.
    async fn credit(
        &self,
        id: Uuid,
        invoice: &EmailedInvoice,
    ) -> Result<Option<BalanceRecharged>, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        let due: Option<(Uuid, String, i64)> = sqlx::query_as(CREDIT)
            .bind(id)
            .bind(&invoice.id)
            .fetch_optional(&mut *transaction)
            .await?;
        if let Some((project_id, balance, cents)) = &due {
            if balance == MarketplaceBalanceType::Ai.as_str() {
                add_ai_credits(&mut transaction, *project_id, *cents).await?;
            } else {
                add_sms_or_call_balance(&mut transaction, *project_id, *cents).await?;
            }
        }
        let credited = what_was_added(id, &mut *transaction).await?;
        match (&due, credited) {
            (Some((project_id, ..)), None) => {
                tracing::error!("Invoice {} is paid, and project {project_id}, whose balance it recharges, is deleted: give the payment back at Stripe", invoice.id);
                let not_credited = sqlx::query(NOT_CREDITED).bind(id);
                not_credited.execute(&mut *transaction).await?;
            }
            (Some((project_id, ..)), Some(_)) => {
                or_logged(
                    self.owe_invoice(&mut transaction, *project_id, invoice)
                        .await,
                    format_args!(
                        "Invoice {} of a balance recharge is not emailed",
                        invoice.id
                    ),
                );
            }
            (None, _) => {}
        }
        transaction.commit().await?;
        if let Some((project_id, balance, _)) = due {
            self.forget_failure(project_id, &balance).await;
        }
        Ok(credited)
    }

    /// Has the invoice of a recharge emailed once `added`, which adds it to its balance, is
    /// committed, where the project has its invoices emailed. An error leaves `added` as it was:
    /// the recharge is added whatever becomes of its invoice.
    async fn owe_invoice(
        &self,
        added: &mut PgConnection,
        project_id: Uuid,
        invoice: &EmailedInvoice,
    ) -> Result<(), String> {
        let Some(emails) = &self.emails else {
            return Ok(());
        };
        let failed = |error: sqlx::Error| error.to_string();
        let mut write = added.begin().await.map_err(failed)?;
        let (is_asked_for, recipients): (bool, Option<String>) = sqlx::query_as(INVOICES_BY_EMAIL)
            .bind(project_id)
            .fetch_one(&mut *write)
            .await
            .map_err(failed)?;
        if is_asked_for {
            let recipients = parse_email_list(recipients.as_deref().unwrap_or_default());
            emails
                .owe(
                    &mut write,
                    invoice,
                    recipients,
                    Some(project_id),
                    Utc::now(),
                )
                .await?;
        }
        write.commit().await.map_err(failed)
    }

    /// Nothing of a recharge is left at Stripe that could be paid.
    async fn taken_back(&self, id: Uuid) {
        let written = sqlx::query(TAKEN_BACK).bind(id).execute(&self.pool).await;
        or_logged(
            written,
            format_args!("Balance recharge {id} is taken back, and is looked up once more"),
        );
    }

    /// Leaves an open recharge to whoever looks it up next, and answers whether it was added to
    /// its balance meanwhile.
    async fn let_go(&self, id: Uuid) -> bool {
        let left = sqlx::query_scalar(LET_GO).bind(id);
        or_logged(
            left.fetch_one(&self.pool).await,
            format_args!("Balance recharge {id} is looked up in ten minutes only"),
        )
        .unwrap_or(false)
    }

    /// Lets Auto Recharge charge again: it is known now what became of the recharge that it waits
    /// because of.
    async fn forget_failure(&self, project_id: Uuid, balance: &str) {
        let key = if balance == MarketplaceBalanceType::Ai.as_str() {
            RechargeGuard::failure_key(project_id)
        } else {
            SmsOrCallAutoRecharge::failure_key(project_id)
        };
        if let Some(cache) = &self.cache {
            or_logged(
                cache.delete(&key).await,
                "Auto Recharge waits an hour before it charges again",
            );
        }
    }
}

/// What a recharge added to its balance, and what the balance is now; `None` without the recharge
/// or its project.
async fn what_was_added(
    id: Uuid,
    read: impl PgExecutor<'_>,
) -> Result<Option<BalanceRecharged>, sqlx::Error> {
    let credited: Option<(i64, i64)> = sqlx::query_as(CREDITED)
        .bind(id)
        .fetch_optional(read)
        .await?;
    Ok(credited.map(
        |(amount_in_cents, balance_in_cents)| BalanceRecharged::Credited {
            amount_in_cents,
            balance_in_cents,
        },
    ))
}

/// What is said when a recharge could not be written down, and so was not charged.
fn not_begun(error: sqlx::Error) -> BillingError {
    tracing::error!(%error, "a balance recharge could not be written down, so nothing was charged");
    BillingError::ServiceUnavailable(NOTHING_CHARGED.to_string())
}
