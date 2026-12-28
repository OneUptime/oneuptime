//! Core PostgreSQL billing DTOs and customer/subscription/invoice/payment-method store.

use super::routes::log_billing_error;
use super::store_metered::{build_initial_metered_plans, row_to_project_billing};
use super::*;
use crate::billing::{
    BillingError, BillingProvider, BillingSettings, ChangePlanRequest, Invoice, PaymentMethod,
    StripeWebhookEvent, SubscriptionPlans, SubscriptionStatus, SubscriptionStatusEntry,
};
use crate::plan_change_notices::SubscriptionNotices;
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_cache::CacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_domain_core::billing_projects::{NO_SUBSCRIPTION_MESSAGE, NO_USAGE_SUBSCRIPTION_MESSAGE};
use ou_domain_core::projects_served_again::{read_served, read_served_before, resume_at};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::Duration;
use uuid::Uuid;

/// The project whose ended subscriptions are replaced, as its row says it, and what with.
struct ReactivateSubscriptionRequest<'a> {
    project_id: Uuid,
    subscription_id: Option<&'a str>,
    metered_subscription_id: Option<&'a str>,
    plan_id: Option<&'a str>,
    stored_seats: Option<i32>,
    trial_ends_at: Option<DateTime<Utc>>,
    provider: &'a dyn BillingProvider,
    plans: &'a SubscriptionPlans,
    billing_settings: &'a BillingSettings,
    now: DateTime<Utc>,
}

// ============================================================================
// Core Store DTOs & Pass Cursors
// ============================================================================

/// Billing columns read from `"Project"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBillingRecord {
    /// Project `_id`.
    pub project_id: Uuid,
    /// `"paymentProviderCustomerId"`.
    pub customer_id: Option<String>,
    /// `"paymentProviderPlanId"`.
    pub plan_id: Option<String>,
    /// `"planName"`.
    pub plan_name: Option<String>,
    /// `"paymentProviderSubscriptionId"`.
    pub subscription_id: Option<String>,
    /// `"paymentProviderSubscriptionStatus"`.
    pub subscription_status: Option<String>,
    /// `"paymentProviderSubscriptionSeats"`.
    pub subscription_seats: Option<i32>,
    /// `"paymentProviderHasPaymentMethod"`.
    pub has_payment_method: Option<bool>,
    /// `"billingMarketplace"`.
    pub billing_marketplace: Option<String>,
    /// `"trialEndsAt"`.
    pub trial_ends_at: Option<DateTime<Utc>>,
}

/// Stored row from `"BillingInvoice"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingInvoiceRecord {
    /// `_id`.
    pub id: Uuid,
    /// `"projectId"`.
    pub project_id: Uuid,
    /// `amount`.
    pub amount: f64,
    /// `"currencyCode"`.
    pub currency_code: String,
    /// `"downloadableLink"`.
    pub downloadable_link: String,
    /// `status`.
    pub status: String,
    /// `"paymentProviderCustomerId"`.
    pub customer_id: String,
    /// `"paymentProviderSubscriptionId"`.
    pub subscription_id: Option<String>,
    /// `"paymentProviderInvoiceId"`.
    pub invoice_id: String,
    /// `"invoiceDate"`.
    pub invoice_date: Option<DateTime<Utc>>,
    /// `"invoiceNumber"`.
    pub invoice_number: Option<String>,
}

/// Which subscription column on `"Project"` a sync targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSubscriptionKind {
    /// Flat-fee plan subscription (`paymentProviderSubscriptionId`).
    Plan,
    /// Metered usage subscription (`paymentProviderMeteredSubscriptionId`).
    Metered,
}

impl ProjectSubscriptionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Metered => "metered",
        }
    }
}

/// What one sync was told by the payment provider already: a project's two subscriptions share
/// its customer, and so its invoices.
#[derive(Default)]
struct ReadOnce {
    statuses: HashMap<String, SubscriptionStatus>,
    unpaid_customers: HashMap<String, bool>,
}

impl ReadOnce {
    async fn status_of(
        &mut self,
        subscription_id: &str,
        provider: &dyn BillingProvider,
    ) -> Result<SubscriptionStatus, BillingError> {
        if let Some(status) = self.statuses.get(subscription_id) {
            return Ok(status.clone());
        }
        let status = provider.get_subscription_status(subscription_id).await?;
        let read = subscription_id.to_string();
        self.statuses.insert(read, status.clone());
        Ok(status)
    }

    /// Whether the customer has an invoice to pay. Nobody has none.
    async fn has_unpaid_invoices(
        &mut self,
        customer_id: Option<&str>,
        provider: &dyn BillingProvider,
    ) -> Result<bool, BillingError> {
        let Some(customer_id) = customer_id else {
            return Ok(false);
        };
        if let Some(has_unpaid) = self.unpaid_customers.get(customer_id) {
            return Ok(*has_unpaid);
        }
        let invoices = provider.get_invoices(customer_id).await?;
        let has_unpaid = invoices
            .iter()
            .any(|invoice| matches!(invoice.status.as_str(), "open" | "uncollectible"));
        self.unpaid_customers
            .insert(customer_id.to_string(), has_unpaid);
        Ok(has_unpaid)
    }

    /// The status `sub` is kept with while the payment provider says it is `status`.
    async fn status_to_keep(
        &mut self,
        sub: &MatchedProjectSubscription,
        status: SubscriptionStatus,
        provider: &dyn BillingProvider,
    ) -> Result<SubscriptionStatus, BillingError> {
        let has_unpaid = !status.is_active()
            && self
                .has_unpaid_invoices(sub.customer_id.as_deref(), provider)
                .await?;
        Ok(status_to_store(status, has_unpaid))
    }
}

/// Summary of one [`PgBillingStore::sync_from_webhook_event`] run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubscriptionSyncResult {
    /// Matching project subscriptions inspected.
    pub subscriptions_found: u64,
    /// Subscription status rows updated via CAS.
    pub statuses_written: u64,
    /// Subscriptions whose status could not be read or written; the log names each.
    pub failed: u64,
}

/// Summary of a diff-based [`PgBillingStore::keep_invoices`] pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeepInvoicesSummary {
    /// New invoice rows inserted.
    pub inserted: u64,
    /// Existing invoice rows updated (columns differed).
    pub updated: u64,
    /// Stale or duplicate invoice rows soft-deleted.
    pub deleted: u64,
}

/// Persisted cursor state for `PaymentProvider:CheckSubscriptionStatus` in Valkey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionStatusPassState {
    /// When the current pass began.
    pub started_at: DateTime<Utc>,
    /// Last Stripe subscription ID read (`starting_after` cursor).
    pub starting_after: Option<String>,
    /// When the pass finished (`None` while in progress).
    pub completed_at: Option<DateTime<Utc>>,
    /// Total subscriptions read across runs of this pass.
    pub subscriptions_read: u64,
    /// Total statuses written across runs of this pass.
    pub statuses_written: u64,
}

/// How a run of `PaymentProvider:CheckSubscriptionStatus` went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubscriptionStatusRun {
    /// The subscriptions it read.
    pub subscriptions_read: u64,
    /// The statuses it brought up to date.
    pub statuses_written: u64,
    /// The statuses it could not read or write, left for the next pass; the log names each.
    pub failed: u64,
    /// What the first of them failed with.
    pub first_error: Option<String>,
}

/// Persisted cursor state for `MeteredPlan:ReportTelemetryMeteredPlan` in Valkey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeteredReportPassState {
    /// When the current pass began.
    pub started_at: DateTime<Utc>,
    /// Last project `_id` completed in order (`None` before the first page).
    pub after_project_id: Option<Uuid>,
    /// When the pass finished (`None` while in progress).
    pub completed_at: Option<DateTime<Utc>>,
    /// Projects processed across runs of this pass.
    pub projects_reported: u64,
    /// Whether the last run left a report the payment provider never answered, for the next one
    /// to send again. Runs look for one all the same while the pass is not done.
    #[serde(default)]
    pub has_unanswered_reports: bool,
}

pub(super) fn billing_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

pub(super) fn pg_billing_err(err: sqlx::Error) -> BillingError {
    BillingError::Api(err.to_string())
}

/// The status of a subscription just created, or nothing when it cannot be read
/// (`findSubscriptionStatus`): that is no reason to lose the subscription itself.
pub(super) async fn find_subscription_status(
    provider: &dyn BillingProvider,
    subscription_id: &str,
) -> Option<SubscriptionStatus> {
    match provider.get_subscription_status(subscription_id).await {
        Ok(status) => Some(status),
        Err(err) => {
            log_billing_error(&format!(
                "Could not read the status of subscription {subscription_id}: {err}"
            ));
            None
        }
    }
}

pub(super) async fn release_optional_lock(semaphore: &Semaphore, held: Option<HeldLock>) {
    if let Some(lock) = held {
        let _ = semaphore.release(&lock).await;
    }
}

pub(super) fn parse_cached_verdict(raw: &str, expected_gen: u64) -> Option<PaygVerdict> {
    let (verdict_str, gen_str) = raw.split_once('|')?;
    if gen_str.parse::<u64>().ok() != Some(expected_gen) {
        return None;
    }
    PaygVerdict::parse(verdict_str)
}

/// PostgreSQL store for Enterprise Billing tables.
#[derive(Clone)]
pub struct PgBillingStore {
    pub(super) pool: PgPool,
    // Where the telemetry the metered report stages the usage of is.
    pub(super) clickhouse: Option<ClickHouseClient>,
    // Who hears that a project was subscribed again.
    notices: SubscriptionNotices,
}

impl fmt::Debug for PgBillingStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PgBillingStore { .. }")
    }
}

pub(super) type ProjectBillingRow = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i32>,
    Option<bool>,
    Option<String>,
    Option<DateTime<Utc>>,
);

type InvoiceRow = (
    Uuid,
    Uuid,
    f64,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    Option<DateTime<Utc>>,
    Option<String>,
);

#[derive(Debug, Clone)]
pub(super) struct MatchedProjectSubscription {
    pub(super) project_id: Uuid,
    pub(super) kind: ProjectSubscriptionKind,
    pub(super) subscription_id: String,
    pub(super) stored_status: Option<String>,
    pub(super) customer_id: Option<String>,
}

impl PgBillingStore {
    /// Creates a new store over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            clickhouse: None,
            notices: SubscriptionNotices::default(),
        }
    }

    /// The same store, telling `notices` of every project it subscribes again.
    #[must_use]
    pub fn telling(mut self, notices: SubscriptionNotices) -> Self {
        self.notices = notices;
        self
    }

    /// Who hears that a project's subscription changed.
    pub(super) fn notices(&self) -> &SubscriptionNotices {
        &self.notices
    }

    /// The same store, its metered report staging the usage of the telemetry in `clickhouse`.
    pub fn with_clickhouse(mut self, clickhouse: Option<ClickHouseClient>) -> Self {
        self.clickhouse = clickhouse;
        self
    }

    /// Reads billing fields for `project_id` from `"Project"`.
    pub async fn get_project_billing(
        &self,
        project_id: Uuid,
    ) -> Result<Option<ProjectBillingRecord>, sqlx::Error> {
        let row: Option<ProjectBillingRow> = sqlx::query_as(
            r#"SELECT _id, "paymentProviderCustomerId", "paymentProviderPlanId", "planName",
                      "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus",
                      "paymentProviderSubscriptionSeats", "paymentProviderHasPaymentMethod",
                      "billingMarketplace", "trialEndsAt"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(row_to_project_billing))
    }

    /// Finds the owning project ID for a Stripe customer ID.
    pub async fn find_project_by_customer_id(
        &self,
        customer_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT _id FROM "Project"
               WHERE "paymentProviderCustomerId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(customer_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Reads `(project_id, financeAccountingEmail)` for a Stripe customer ID.
    pub async fn find_project_finance_email_by_customer_id(
        &self,
        customer_id: &str,
    ) -> Result<Option<(Uuid, Option<String>)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT _id, "financeAccountingEmail"
               FROM "Project"
               WHERE "paymentProviderCustomerId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(customer_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Upserts a `"BillingPaymentMethod"` row and marks `"Project"."paymentProviderHasPaymentMethod"`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_payment_method(
        &self,
        project_id: Uuid,
        customer_id: &str,
        payment_method_id: &str,
        method_type: &str,
        last4: &str,
        is_default: bool,
        now: DateTime<Utc>,
    ) -> Result<Uuid, sqlx::Error> {
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "BillingPaymentMethod"
               WHERE "paymentProviderPaymentMethodId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(payment_method_id)
        .fetch_optional(&self.pool)
        .await?;

        let id = match existing {
            Some(id) => {
                sqlx::query(
                    r#"UPDATE "BillingPaymentMethod"
                       SET "paymentMethodType" = $2, "last4Digits" = $3, "isDefault" = $4,
                           "updatedAt" = NOW()
                       WHERE _id = $1"#,
                )
                .bind(id)
                .bind(method_type)
                .bind(last4)
                .bind(is_default)
                .execute(&self.pool)
                .await?;
                id
            }
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "BillingPaymentMethod"
                       (_id, version, "projectId", "paymentMethodType",
                        "paymentProviderPaymentMethodId", "paymentProviderCustomerId",
                        "last4Digits", "isDefault", "createdByActorType")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'System')"#,
                )
                .bind(id)
                .bind(project_id)
                .bind(method_type)
                .bind(payment_method_id)
                .bind(customer_id)
                .bind(last4)
                .bind(is_default)
                .execute(&self.pool)
                .await?;
                id
            }
        };

        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderHasPaymentMethod" = true,
                   "paymentProviderPaymentMethodReadAt" = $2,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(project_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Replaces all stored `"BillingPaymentMethod"` rows for `project_id` with `methods`
    /// atomically inside a per-project serialized transaction.
    pub async fn replace_payment_methods(
        &self,
        project_id: Uuid,
        customer_id: &str,
        methods: &[PaymentMethod],
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(r#"SELECT pg_advisory_xact_lock(hashtextextended($1, 0))"#)
            .bind(format!("billing-pm-replace:{project_id}"))
            .execute(&mut *tx)
            .await?;

        sqlx::query(
            r#"UPDATE "BillingPaymentMethod"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .execute(&mut *tx)
        .await?;

        for method in methods {
            sqlx::query(
                r#"INSERT INTO "BillingPaymentMethod"
                   (_id, version, "projectId", "paymentMethodType",
                    "paymentProviderPaymentMethodId", "paymentProviderCustomerId",
                    "last4Digits", "isDefault", "createdByActorType")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(&method.payment_method_type)
            .bind(&method.id)
            .bind(customer_id)
            .bind(&method.last4_digits)
            .bind(method.is_default)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Soft-deletes a `"BillingPaymentMethod"` by Stripe payment method ID and updates the project's flag.
    pub async fn detach_payment_method(
        &self,
        payment_method_id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let project_id: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "BillingPaymentMethod"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "paymentProviderPaymentMethodId" = $1 AND "deletedAt" IS NULL
               RETURNING "projectId""#,
        )
        .bind(payment_method_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(pid) = project_id else {
            return Ok(false);
        };
        let remaining: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderHasPaymentMethod" = $2,
                   "paymentProviderPaymentMethodReadAt" = $3,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(pid)
        .bind(remaining > 0)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }

    /// Upserts a `"BillingInvoice"` row.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_invoice(
        &self,
        project_id: Uuid,
        customer_id: &str,
        subscription_id: Option<&str>,
        invoice_id: &str,
        amount: f64,
        currency_code: &str,
        downloadable_link: &str,
        status: &str,
        invoice_date: Option<DateTime<Utc>>,
        invoice_number: Option<&str>,
    ) -> Result<Uuid, sqlx::Error> {
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "BillingInvoice"
               WHERE "paymentProviderInvoiceId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(invoice_id)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(id) = existing {
            sqlx::query(
                r#"UPDATE "BillingInvoice"
                   SET amount = ($2::float8)::numeric,
                       status = $3,
                       "downloadableLink" = $4,
                       "invoiceNumber" = COALESCE($5, "invoiceNumber"),
                       "invoiceDate" = COALESCE($6, "invoiceDate"),
                       "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(id)
            .bind(amount)
            .bind(status)
            .bind(downloadable_link)
            .bind(invoice_number)
            .bind(invoice_date)
            .execute(&self.pool)
            .await?;
            return Ok(id);
        }

        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BillingInvoice"
               (_id, version, "projectId", amount, "currencyCode", "downloadableLink",
                status, "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber", "createdByActorType")
               VALUES ($1, 1, $2, ($3::float8)::numeric, $4, $5, $6, $7, $8, $9, $10, $11,
                       'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(amount)
        .bind(currency_code)
        .bind(downloadable_link)
        .bind(status)
        .bind(customer_id)
        .bind(subscription_id)
        .bind(invoice_id)
        .bind(invoice_date)
        .bind(invoice_number)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Diff-based invoice synchronization (`BillingInvoiceService.keepInvoices`):
    /// inserts missing invoices, updates only rows whose columns changed, and soft-deletes
    /// duplicates and invoices no longer listed by the provider.
    pub async fn keep_invoices(
        &self,
        project_id: Uuid,
        invoices: &[Invoice],
    ) -> Result<KeepInvoicesSummary, sqlx::Error> {
        let stored = self.list_invoices(project_id).await?;
        let mut stored_by_id: HashMap<String, BillingInvoiceRecord> = HashMap::new();
        let mut to_remove: Vec<Uuid> = Vec::new();
        for row in stored {
            if stored_by_id.contains_key(&row.invoice_id) {
                to_remove.push(row.id);
            } else {
                stored_by_id.insert(row.invoice_id.clone(), row);
            }
        }

        let mut summary = KeepInvoicesSummary::default();
        let mut listed: HashSet<&str> = HashSet::new();

        for inv in invoices {
            listed.insert(inv.id.as_str());
            let wanted_amount = inv.amount as f64;
            let wanted_sub = inv.subscription_id.as_deref().unwrap_or("");
            let wanted_number = inv.invoice_number.as_deref().unwrap_or("Unknown");
            match stored_by_id.get(&inv.id) {
                None => {
                    sqlx::query(
                        r#"INSERT INTO "BillingInvoice"
                           (_id, version, "projectId", amount, "currencyCode", "downloadableLink",
                            status, "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                            "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber",
                            "createdByActorType")
                           VALUES ($1, 1, $2, ($3::float8)::numeric, $4, $5, $6, $7, $8, $9, $10, $11,
                                   'System')"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(wanted_amount)
                    .bind(&inv.currency_code)
                    .bind(&inv.downloadable_link)
                    .bind(&inv.status)
                    .bind(&inv.customer_id)
                    .bind(wanted_sub)
                    .bind(&inv.id)
                    .bind(inv.invoice_date)
                    .bind(wanted_number)
                    .execute(&self.pool)
                    .await?;
                    summary.inserted += 1;
                }
                Some(existing) => {
                    let stored_sub = existing.subscription_id.as_deref().unwrap_or("");
                    let stored_number = existing.invoice_number.as_deref().unwrap_or("");
                    let date_changed = existing.invoice_date.map(|d| d.timestamp_millis())
                        != Some(inv.invoice_date.timestamp_millis());
                    let changed = (existing.amount - wanted_amount).abs() > f64::EPSILON
                        || existing.currency_code != inv.currency_code
                        || existing.downloadable_link != inv.downloadable_link
                        || existing.status != inv.status
                        || existing.customer_id != inv.customer_id
                        || stored_sub != wanted_sub
                        || date_changed
                        || stored_number != wanted_number;
                    if changed {
                        sqlx::query(
                            r#"UPDATE "BillingInvoice"
                               SET amount = ($2::float8)::numeric,
                                   "currencyCode" = $3,
                                   "downloadableLink" = $4,
                                   status = $5,
                                   "paymentProviderCustomerId" = $6,
                                   "paymentProviderSubscriptionId" = $7,
                                   "invoiceDate" = $8,
                                   "invoiceNumber" = $9,
                                   "updatedAt" = NOW()
                               WHERE _id = $1"#,
                        )
                        .bind(existing.id)
                        .bind(wanted_amount)
                        .bind(&inv.currency_code)
                        .bind(&inv.downloadable_link)
                        .bind(&inv.status)
                        .bind(&inv.customer_id)
                        .bind(wanted_sub)
                        .bind(inv.invoice_date)
                        .bind(wanted_number)
                        .execute(&self.pool)
                        .await?;
                        summary.updated += 1;
                    }
                }
            }
        }

        for (inv_id, row) in &stored_by_id {
            if !listed.contains(inv_id.as_str()) {
                to_remove.push(row.id);
            }
        }
        if !to_remove.is_empty() {
            let res = sqlx::query(
                r#"UPDATE "BillingInvoice"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1 AND _id = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(&to_remove)
            .execute(&self.pool)
            .await?;
            summary.deleted = res.rows_affected();
        }
        Ok(summary)
    }

    /// GlobalCache key for `billing-invoice-list-read-{projectId}`.
    pub fn invoice_list_read_key(project_id: Uuid) -> String {
        format!("{INVOICE_LIST_READ_NAMESPACE}-{project_id}")
    }

    /// Whether `project_id`'s invoice list was read within the last 5 minutes.
    pub async fn was_invoice_list_read_recently(
        cache: Option<&dyn CacheBackend>,
        project_id: Uuid,
    ) -> bool {
        let Some(cache) = cache else {
            return false;
        };
        cache
            .get(&Self::invoice_list_read_key(project_id))
            .await
            .ok()
            .flatten()
            .is_some()
    }

    /// Marks `project_id`'s invoice list as freshly read for 5 minutes (never throws).
    pub async fn remember_invoice_list_read(
        cache: Option<&dyn CacheBackend>,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) {
        if let Some(cache) = cache {
            let _ = cache
                .set(
                    &Self::invoice_list_read_key(project_id),
                    now.to_rfc3339(),
                    Duration::from_secs(INVOICE_LIST_FRESH_FOR_SECS),
                )
                .await;
        }
    }

    /// Forgets the 5-minute invoice list freshness marker (never throws).
    pub async fn forget_invoice_list_read(cache: Option<&dyn CacheBackend>, project_id: Uuid) {
        if let Some(cache) = cache {
            let _ = cache.delete(&Self::invoice_list_read_key(project_id)).await;
        }
    }

    /// Node's `BillingInvoiceService.refreshSubscriptionStatus`: locks under
    /// `mutex:BillingInoviceService.refreshSubscriptionStatus-{projectId}`, skips
    /// marketplace-billed projects, refreshes both subscription statuses, runs
    /// `ProjectsServedAgain`, and reactivates inactive subscriptions once all invoices are paid.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn refresh_subscription_status(
        &self,
        project_id: Uuid,
        provider: &dyn BillingProvider,
        semaphore: &Semaphore,
        now: DateTime<Utc>,
    ) -> Result<(), BillingError> {
        self.refresh_subscription_status_with_plans(
            project_id,
            provider,
            &SubscriptionPlans::default(),
            &BillingSettings::default(),
            semaphore,
            now,
        )
        .await
    }

    /// Like [`Self::refresh_subscription_status`], also reactivating canceled/expired
    /// subscriptions at Stripe via `change_plan_full` when `plans` resolves the project's
    /// plan and every invoice has been paid (`#14483` Finding 4, Node's `reactiveSubscription`).
    pub async fn refresh_subscription_status_with_plans(
        &self,
        project_id: Uuid,
        provider: &dyn BillingProvider,
        plans: &SubscriptionPlans,
        billing_settings: &BillingSettings,
        semaphore: &Semaphore,
        now: DateTime<Utc>,
    ) -> Result<(), BillingError> {
        let lock_req = LockRequest {
            namespace: REFRESH_SUBSCRIPTION_LOCK_NAMESPACE.to_string(),
            key: project_id.to_string(),
            lock_timeout: Some(Duration::from_millis(15_000)),
            acquire_timeout: Some(Duration::from_millis(20_000)),
            ..LockRequest::default()
        };
        let held = semaphore.lock(lock_req).await.ok();

        let result = self
            .refresh_subscription_status_inner(project_id, provider, plans, billing_settings, now)
            .await;

        release_optional_lock(semaphore, held).await;
        result
    }

    async fn refresh_subscription_status_inner(
        &self,
        project_id: Uuid,
        provider: &dyn BillingProvider,
        plans: &SubscriptionPlans,
        billing_settings: &BillingSettings,
        now: DateTime<Utc>,
    ) -> Result<(), BillingError> {
        type RefreshRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i32>,
            Option<DateTime<Utc>>,
        );
        let row: Option<RefreshRow> = sqlx::query_as(
            r#"SELECT "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                      "paymentProviderMeteredSubscriptionId", "billingMarketplace",
                      "paymentProviderPlanId", "paymentProviderSubscriptionSeats",
                      "trialEndsAt"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_billing_err)?;

        let Some((
            customer_id,
            plan_sub_id,
            metered_sub_id,
            billing_marketplace,
            plan_id,
            stored_seats,
            trial_ends_at,
        )) = row
        else {
            return Err(BillingError::BadData("Project not found".to_string()));
        };
        if billing_marketplace.is_some() {
            return Ok(());
        }
        let Some(cid) = customer_id.filter(|s| !s.is_empty()) else {
            return Err(BillingError::BadData(
                "Payment provider customer id not found.".to_string(),
            ));
        };

        let plan_status = match plan_sub_id.as_deref().filter(|s| !s.is_empty()) {
            Some(sub_id) => Some(provider.get_subscription_status(sub_id).await?),
            None => None,
        };
        let metered_status = match metered_sub_id.as_deref().filter(|s| !s.is_empty()) {
            Some(sub_id) => match provider.get_subscription_status(sub_id).await {
                // Stripe does not have it any more, which says nothing of the project: when the
                // plan's has ended, the renewal makes another in place of both.
                Err(BillingError::StripeApi { status: 404, .. }) => None,
                read => Some(read?),
            },
            None => None,
        };

        let served_before = read_served(&self.pool, &[project_id]).await;
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionStatus" = COALESCE($2, "paymentProviderSubscriptionStatus"),
                   "paymentProviderMeteredSubscriptionStatus" = COALESCE($3, "paymentProviderMeteredSubscriptionStatus"),
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(plan_status.as_ref().map(SubscriptionStatus::as_str))
        .bind(metered_status.as_ref().map(SubscriptionStatus::as_str))
        .execute(&self.pool)
        .await
        .map_err(pg_billing_err)?;
        self.status_written(project_id, served_before.as_ref(), now)
            .await;

        let any_inactive = plan_status
            .as_ref()
            .is_some_and(|s| !is_subscription_status_active(s.as_str()))
            || metered_status
                .as_ref()
                .is_some_and(|s| !is_subscription_status_active(s.as_str()));
        if any_inactive {
            let invoices = provider.get_invoices(&cid).await?;
            let has_unpaid = invoices
                .iter()
                .any(|inv| matches!(inv.status.as_str(), "open" | "uncollectible"));
            if !has_unpaid {
                let served_before = read_served(&self.pool, &[project_id]).await;
                if let Err(err) = self
                    .reactivate_project_subscription(ReactivateSubscriptionRequest {
                        project_id,
                        subscription_id: plan_sub_id.as_deref().filter(|s| !s.is_empty()),
                        metered_subscription_id: metered_sub_id
                            .as_deref()
                            .filter(|s| !s.is_empty()),
                        plan_id: plan_id.as_deref().filter(|s| !s.is_empty()),
                        stored_seats,
                        trial_ends_at,
                        provider,
                        plans,
                        billing_settings,
                        now,
                    })
                    .await
                {
                    log_billing_error(&format!(
                        "refreshSubscriptionStatus project={project_id}: reactiveSubscription failed ({err}); marking active because all invoices are paid"
                    ));
                }
                sqlx::query(
                    r#"UPDATE "Project"
                       SET "paymentProviderSubscriptionStatus" = CASE WHEN "paymentProviderSubscriptionId" IS NOT NULL THEN 'active' ELSE "paymentProviderSubscriptionStatus" END,
                           "paymentProviderMeteredSubscriptionStatus" = CASE WHEN "paymentProviderMeteredSubscriptionId" IS NOT NULL THEN 'active' ELSE "paymentProviderMeteredSubscriptionStatus" END,
                           "paymentFailedDate" = NULL,
                           "paymentSuccessDate" = $2,
                           "updatedAt" = NOW()
                       WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(pg_billing_err)?;
                self.status_written(project_id, served_before.as_ref(), now)
                    .await;
            }
        }
        Ok(())
    }

    /// Node's `ProjectService.reactiveSubscription`: replaces the project's ended subscriptions
    /// with new ones on the same plan, for the same people, with what is left of its trial, and
    /// has the project name them. Refuses, before the payment provider is asked for anything, a
    /// project that does not say what it subscribed to.
    async fn reactivate_project_subscription(
        &self,
        req: ReactivateSubscriptionRequest<'_>,
    ) -> Result<(), BillingError> {
        let ReactivateSubscriptionRequest {
            project_id,
            subscription_id,
            metered_subscription_id,
            plan_id,
            stored_seats,
            trial_ends_at,
            provider,
            plans,
            billing_settings,
            now,
        } = req;
        let refused = |message: &str| BillingError::BadData(message.to_string());
        let subscription_id = subscription_id.ok_or_else(|| refused(NO_SUBSCRIPTION_MESSAGE))?;
        let metered_subscription_id =
            metered_subscription_id.ok_or_else(|| refused(NO_USAGE_SUBSCRIPTION_MESSAGE))?;
        // No count yet, while the seats are on their way to the payment provider: the people the
        // project has.
        let seats = match stored_seats {
            Some(seats) => i64::from(seats),
            None => sqlx::query_scalar(
                r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_one(&self.pool)
            .await
            .map_err(pg_billing_err)?,
        };
        let seats = u64::try_from(seats)
            .ok()
            .filter(|seats| *seats > 0)
            .ok_or_else(|| {
                refused("The project's subscription does not say how many seats it has.")
            })?;
        let plan_id = plan_id.ok_or_else(|| {
            refused("The project's subscription does not say which plan it is on.")
        })?;
        let plan = plans
            .by_id(plan_id)
            .ok_or_else(|| refused("The project's plan is not one this server offers."))?;

        let metered_plans = build_initial_metered_plans(billing_settings);
        let outcome = provider
            .change_plan_full(ChangePlanRequest {
                project_id: &project_id.to_string(),
                subscription_id,
                metered_subscription_id: Some(metered_subscription_id),
                server_metered_plans: &metered_plans,
                new_plan: plan,
                quantity: seats,
                is_yearly: plans.is_yearly_plan(plan_id),
                end_trial_at: trial_ends_at.filter(|trial_ends_at| *trial_ends_at > now),
                require_payment_method: true,
            })
            .await?;
        // The new subscriptions exist from here on: the project names them whatever else fails.
        let status = find_subscription_status(provider, &outcome.subscription_id).await;
        let metered_status =
            find_subscription_status(provider, &outcome.metered_subscription_id).await;
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionId" = $2,
                   "paymentProviderMeteredSubscriptionId" = $3,
                   "paymentProviderSubscriptionStatus" = COALESCE($4, "paymentProviderSubscriptionStatus"),
                   "paymentProviderMeteredSubscriptionStatus" = COALESCE($5, "paymentProviderMeteredSubscriptionStatus"),
                   "trialEndsAt" = COALESCE($6, "trialEndsAt"),
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&outcome.subscription_id)
        .bind(&outcome.metered_subscription_id)
        .bind(status.as_ref().map(SubscriptionStatus::as_str))
        .bind(metered_status.as_ref().map(SubscriptionStatus::as_str))
        .bind(outcome.trial_ends_at)
        .execute(&self.pool)
        .await
        .map_err(pg_billing_err)?;
        let not_cancelled = &outcome.subscription_ids_pending_cancellation;
        self.notices
            .subscription_changed(&self.pool, project_id, not_cancelled)
            .await;
        Ok(())
    }

    /// Lists `"BillingInvoice"` rows for `project_id`.
    pub async fn list_invoices(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<BillingInvoiceRecord>, sqlx::Error> {
        let rows: Vec<InvoiceRow> = sqlx::query_as(
            r#"SELECT _id, "projectId", amount::float8, "currencyCode", "downloadableLink",
                      status, "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                      "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber"
               FROM "BillingInvoice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    pid,
                    amount,
                    currency_code,
                    downloadable_link,
                    status,
                    customer_id,
                    subscription_id,
                    invoice_id,
                    invoice_date,
                    invoice_number,
                )| BillingInvoiceRecord {
                    id,
                    project_id: pid,
                    amount,
                    currency_code,
                    downloadable_link,
                    status,
                    customer_id,
                    subscription_id,
                    invoice_id,
                    invoice_date,
                    invoice_number,
                },
            )
            .collect())
    }

    /// Atomically marks an unused `"PromoCode"` as redeemed by `project_id`.
    pub async fn redeem_promo_code(
        &self,
        promo_code_id: &str,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "PromoCode"
               SET "isPromoCodeUsed" = true,
                   "promoCodeUsedAt" = $2,
                   "projectId" = $3,
                   "updatedAt" = NOW()
               WHERE "promoCodeId" = $1
                 AND "isPromoCodeUsed" = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(promo_code_id)
        .bind(now)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Atomically claims an unused `"PromoCode"` before project creation so concurrent requests
    /// cannot redeem the same code twice.
    pub async fn claim_promo_code(
        &self,
        promo_code_id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "PromoCode"
               SET "isPromoCodeUsed" = true,
                   "promoCodeUsedAt" = $2,
                   "updatedAt" = NOW()
               WHERE "promoCodeId" = $1
                 AND "isPromoCodeUsed" = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(promo_code_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Associates a previously claimed `"PromoCode"` row with the newly created `project_id`.
    pub async fn attach_claimed_promo_code_to_project(
        &self,
        promo_code_id: &str,
        project_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "PromoCode"
               SET "projectId" = $2,
                   "updatedAt" = NOW()
               WHERE "promoCodeId" = $1
                 AND "isPromoCodeUsed" = true
                 AND "projectId" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(promo_code_id)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Releases an unclaimed-project `"PromoCode"` reservation when project creation fails.
    pub async fn release_promo_code_claim(&self, promo_code_id: &str) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "PromoCode"
               SET "isPromoCodeUsed" = false,
                   "promoCodeUsedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "promoCodeId" = $1
                 AND "projectId" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(promo_code_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Updates a project's Stripe subscription status (primary or metered).
    pub async fn update_subscription_status_by_id(
        &self,
        subscription_id: &str,
        status: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let primary = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionStatus" = $2::text,
                   "paymentFailedDate" = CASE WHEN $2 IN ('past_due', 'unpaid', 'incomplete_expired') THEN COALESCE("paymentFailedDate", $3) ELSE NULL END,
                   "paymentSuccessDate" = CASE WHEN $2 IN ('active', 'trialing') THEN $3 ELSE "paymentSuccessDate" END,
                   "updatedAt" = NOW()
               WHERE "paymentProviderSubscriptionId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .bind(status)
        .bind(now)
        .execute(&self.pool)
        .await?;
        let metered = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderMeteredSubscriptionStatus" = $2,
                   "updatedAt" = NOW()
               WHERE "paymentProviderMeteredSubscriptionId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(primary.rows_affected() + metered.rows_affected())
    }

    pub(super) async fn find_project_subscriptions_by_sub_id(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<MatchedProjectSubscription>, sqlx::Error> {
        type SubRow = (Uuid, Option<String>, Option<String>);
        let plan_rows: Vec<SubRow> = sqlx::query_as(
            r#"SELECT _id, "paymentProviderSubscriptionStatus", "paymentProviderCustomerId"
               FROM "Project"
               WHERE "paymentProviderSubscriptionId" = $1
                 AND "billingMarketplace" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .fetch_all(&self.pool)
        .await?;
        let metered_rows: Vec<SubRow> = sqlx::query_as(
            r#"SELECT _id, "paymentProviderMeteredSubscriptionStatus", "paymentProviderCustomerId"
               FROM "Project"
               WHERE "paymentProviderMeteredSubscriptionId" = $1
                 AND "billingMarketplace" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(plan_rows.len() + metered_rows.len());
        for (project_id, stored_status, customer_id) in plan_rows {
            out.push(MatchedProjectSubscription {
                project_id,
                kind: ProjectSubscriptionKind::Plan,
                subscription_id: subscription_id.to_string(),
                stored_status,
                customer_id,
            });
        }
        for (project_id, stored_status, customer_id) in metered_rows {
            out.push(MatchedProjectSubscription {
                project_id,
                kind: ProjectSubscriptionKind::Metered,
                subscription_id: subscription_id.to_string(),
                stored_status,
                customer_id,
            });
        }
        Ok(out)
    }

    async fn find_project_subscriptions_by_customer_id(
        &self,
        customer_id: &str,
    ) -> Result<Vec<MatchedProjectSubscription>, sqlx::Error> {
        type CustRow = (
            Uuid,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<CustRow> = sqlx::query_as(
            r#"SELECT _id,
                      "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus",
                      "paymentProviderMeteredSubscriptionId", "paymentProviderMeteredSubscriptionStatus"
               FROM "Project"
               WHERE "paymentProviderCustomerId" = $1
                 AND "billingMarketplace" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(customer_id)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::new();
        for (pid, plan_id, plan_status, metered_id, metered_status) in rows {
            if let Some(sub_id) = plan_id.filter(|s| !s.is_empty()) {
                out.push(MatchedProjectSubscription {
                    project_id: pid,
                    kind: ProjectSubscriptionKind::Plan,
                    subscription_id: sub_id,
                    stored_status: plan_status,
                    customer_id: Some(customer_id.to_string()),
                });
            }
            if let Some(sub_id) = metered_id.filter(|s| !s.is_empty()) {
                out.push(MatchedProjectSubscription {
                    project_id: pid,
                    kind: ProjectSubscriptionKind::Metered,
                    subscription_id: sub_id,
                    stored_status: metered_status,
                    customer_id: Some(customer_id.to_string()),
                });
            }
        }
        Ok(out)
    }

    pub(super) async fn write_subscription_status_cas(
        &self,
        sub: &MatchedProjectSubscription,
        new_status: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let may_serve = is_subscription_status_active(new_status);
        let served_before = read_served_before(&self.pool, &[sub.project_id], may_serve).await;
        let res = match sub.kind {
            ProjectSubscriptionKind::Plan => sqlx::query(
                r#"UPDATE "Project"
                   SET "paymentProviderSubscriptionStatus" = $4::text,
                       "paymentFailedDate" = CASE WHEN $4 IN ('past_due', 'unpaid', 'incomplete_expired') THEN COALESCE("paymentFailedDate", $5) ELSE NULL END,
                       "paymentSuccessDate" = CASE WHEN $4 IN ('active', 'trialing') THEN $5 ELSE "paymentSuccessDate" END,
                       "updatedAt" = NOW()
                   WHERE _id = $1
                     AND "paymentProviderSubscriptionId" = $2
                     AND "paymentProviderSubscriptionStatus" IS NOT DISTINCT FROM $3
                     AND "billingMarketplace" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(sub.project_id)
            .bind(&sub.subscription_id)
            .bind(sub.stored_status.as_deref())
            .bind(new_status)
            .bind(now)
            .execute(&self.pool)
            .await?,
            ProjectSubscriptionKind::Metered => sqlx::query(
                r#"UPDATE "Project"
                   SET "paymentProviderMeteredSubscriptionStatus" = $4,
                       "updatedAt" = NOW()
                   WHERE _id = $1
                     AND "paymentProviderMeteredSubscriptionId" = $2
                     AND "paymentProviderMeteredSubscriptionStatus" IS NOT DISTINCT FROM $3
                     AND "billingMarketplace" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(sub.project_id)
            .bind(&sub.subscription_id)
            .bind(sub.stored_status.as_deref())
            .bind(new_status)
            .execute(&self.pool)
            .await?,
        };
        let written = res.rows_affected() > 0;
        if written {
            self.status_written(sub.project_id, served_before.as_ref(), now)
                .await;
        }
        Ok(written)
    }

    /// A subscription's status was written: this server goes by it from the project's next request
    /// on (`forgetCurrentPlan`), and a project that is served now and was not among
    /// `served_before` has its probes' work made due (`ProjectsServedAgain.resume`).
    async fn status_written(
        &self,
        project_id: Uuid,
        served_before: Option<&HashSet<Uuid>>,
        now: DateTime<Utc>,
    ) {
        self.notices.forget_plan(project_id).await;
        let cache = self.notices.cache.as_deref();
        resume_at(&self.pool, cache, &[project_id], served_before, now).await;
    }

    /// Brings the kept status of each of `subs` up to date (`syncSubscriptions`). One that cannot be
    /// read or written is logged and counted, and the others are brought up to date all the same.
    async fn sync_matched_subscriptions(
        &self,
        subs: &[MatchedProjectSubscription],
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> SubscriptionSyncResult {
        let mut read = ReadOnce::default();
        let mut result = SubscriptionSyncResult {
            subscriptions_found: subs.len() as u64,
            ..SubscriptionSyncResult::default()
        };
        for sub in subs {
            match self.sync_subscription(sub, &mut read, provider, now).await {
                Ok(true) => result.statuses_written += 1,
                Ok(false) => {}
                Err(err) => {
                    result.failed += 1;
                    log_sync_failure(sub, &err);
                }
            }
        }
        result
    }

    /// Brings the projects that name one of the subscriptions of a page up to date
    /// (`reconcileSubscriptionStatusPage`). The status the page lists says which may have changed,
    /// and each of those is read again before it is written: the webhook may have brought a newer
    /// one since. One that cannot be read or written is logged and counted, and the others are
    /// brought up to date all the same.
    pub(super) async fn sync_listed_subscriptions(
        &self,
        listed: &[SubscriptionStatusEntry],
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
        run: &mut SubscriptionStatusRun,
    ) -> Result<(), sqlx::Error> {
        let mut read = ReadOnce::default();
        for entry in listed {
            for sub in self.find_project_subscriptions_by_sub_id(&entry.id).await? {
                let kept = read
                    .status_to_keep(&sub, entry.status.clone(), provider)
                    .await;
                let synced = match kept {
                    Ok(kept) if sub.stored_status.as_deref() == Some(kept.as_str()) => continue,
                    Ok(_) => self.sync_subscription(&sub, &mut read, provider, now).await,
                    Err(err) => Err(err),
                };
                match synced {
                    Ok(written) => run.statuses_written += u64::from(written),
                    Err(err) => {
                        log_sync_failure(&sub, &err);
                        run.failed += 1;
                        run.first_error.get_or_insert_with(|| err.to_string());
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether `sub`'s kept status was another than the payment provider's, and was written.
    async fn sync_subscription(
        &self,
        sub: &MatchedProjectSubscription,
        read: &mut ReadOnce,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<bool, BillingError> {
        let status = read.status_of(&sub.subscription_id, provider).await?;
        let target = read.status_to_keep(sub, status, provider).await?;
        if sub.stored_status.as_deref() == Some(target.as_str()) {
            return Ok(false);
        }
        self.write_subscription_status_cas(sub, target.as_str(), now)
            .await
            .map_err(pg_billing_err)
    }

    /// Node's `SubscriptionStatusSync.syncFromWebhookEvent`: re-reads live status from Stripe,
    /// checks unpaid invoices for inactive statuses, and CAS-updates matching non-marketplace rows.
    /// Provider read errors are logged without failing the webhook; PostgreSQL errors propagate.
    pub async fn sync_from_webhook_event(
        &self,
        event: &StripeWebhookEvent,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<SubscriptionSyncResult, sqlx::Error> {
        let obj = &event.data["object"];
        let subs = match event.event_type.as_str() {
            "customer.subscription.created"
            | "customer.subscription.updated"
            | "customer.subscription.deleted" => {
                let Some(sub_id) = obj["id"].as_str().filter(|s| !s.is_empty()) else {
                    return Ok(SubscriptionSyncResult::default());
                };
                let subs = self.find_project_subscriptions_by_sub_id(sub_id).await?;
                if let Some(event_status) = obj["status"]
                    .as_str()
                    .filter(|status| SETTLED_SUBSCRIPTION_STATUSES.contains(status))
                {
                    if !subs.is_empty()
                        && subs
                            .iter()
                            .all(|s| s.stored_status.as_deref() == Some(event_status))
                    {
                        return Ok(SubscriptionSyncResult {
                            subscriptions_found: subs.len() as u64,
                            ..SubscriptionSyncResult::default()
                        });
                    }
                }
                subs
            }
            "invoice.paid" | "invoice.payment_failed" => {
                let Some(cid) = obj["customer"].as_str().filter(|s| !s.is_empty()) else {
                    return Ok(SubscriptionSyncResult::default());
                };
                let subs = self.find_project_subscriptions_by_customer_id(cid).await?;
                if event.event_type == "invoice.paid"
                    && subs.iter().all(|s| {
                        s.stored_status
                            .as_deref()
                            .is_some_and(|status| SETTLED_SUBSCRIPTION_STATUSES.contains(&status))
                    })
                {
                    return Ok(SubscriptionSyncResult {
                        subscriptions_found: subs.len() as u64,
                        ..SubscriptionSyncResult::default()
                    });
                }
                subs
            }
            _ => return Ok(SubscriptionSyncResult::default()),
        };
        Ok(self.sync_matched_subscriptions(&subs, provider, now).await)
    }
}

fn log_sync_failure(sub: &MatchedProjectSubscription, err: &BillingError) {
    log_billing_error(&format!(
        "Could not bring the status of project {}'s {} subscription {} up to date: {err}",
        sub.project_id,
        sub.kind.as_str(),
        sub.subscription_id
    ));
}
