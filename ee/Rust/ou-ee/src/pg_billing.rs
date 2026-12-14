//! PostgreSQL-backed Enterprise Billing store, `/api/billing/*` router, and billing
//! reconciliation job helpers over `Project`, `BillingInvoice`, `BillingPaymentMethod`,
//! `PromoCode`, `TeamMember`, `Monitor`, and `TelemetryUsageBilling`.

use crate::billing::{
    verify_stripe_webhook_signature, BillingError, BillingProvider, StripeWebhookEvent,
    PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS,
};
use crate::caller::{thrown, unexplained, with_callers, Caller, EeAuth};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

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
    /// `amount` (USD).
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

/// Stored row from `"BillingPaymentMethod"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingPaymentMethodRecord {
    /// `_id`.
    pub id: Uuid,
    /// `"projectId"`.
    pub project_id: Uuid,
    /// `"paymentMethodType"`.
    pub payment_method_type: String,
    /// `"paymentProviderPaymentMethodId"`.
    pub payment_method_id: String,
    /// `"paymentProviderCustomerId"`.
    pub customer_id: String,
    /// `"last4Digits"`.
    pub last4_digits: String,
    /// `"isDefault"`.
    pub is_default: bool,
}

/// Stored row from `"PromoCode"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoCodeRecord {
    /// `_id`.
    pub id: Uuid,
    /// `"promoCodeId"`.
    pub promo_code_id: String,
    /// `"planType"`.
    pub plan_type: Option<String>,
    /// `"isPromoCodeUsed"`.
    pub is_used: bool,
    /// `"projectId"`.
    pub project_id: Option<Uuid>,
}

fn billing_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

/// PostgreSQL store for Enterprise Billing tables.
#[derive(Clone)]
pub struct PgBillingStore {
    pool: PgPool,
}

impl fmt::Debug for PgBillingStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PgBillingStore { .. }")
    }
}

type ProjectBillingRow = (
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

type PaymentMethodRow = (Uuid, Uuid, String, String, String, String, Option<bool>);

impl PgBillingStore {
    /// Creates a new store over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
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

    /// Returns whether `project_id` may run pay-as-you-go work.
    pub async fn can_use_pay_as_you_go(&self, project_id: Uuid) -> Result<bool, sqlx::Error> {
        let Some(project) = self.get_project_billing(project_id).await? else {
            return Ok(false);
        };
        if project.has_payment_method == Some(true) || project.billing_marketplace.is_some() {
            return Ok(true);
        }
        let method_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(method_count > 0)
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
                        "last4Digits", "isDefault")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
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

    /// Lists active `"BillingPaymentMethod"` rows for `project_id`.
    pub async fn list_payment_methods(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<BillingPaymentMethodRecord>, sqlx::Error> {
        let rows: Vec<PaymentMethodRow> = sqlx::query_as(
            r#"SELECT _id, "projectId", "paymentMethodType", "paymentProviderPaymentMethodId",
                      "paymentProviderCustomerId", "last4Digits", "isDefault"
               FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, pid, method_type, pm_id, cust_id, last4, is_def)| {
                BillingPaymentMethodRecord {
                    id,
                    project_id: pid,
                    payment_method_type: method_type,
                    payment_method_id: pm_id,
                    customer_id: cust_id,
                    last4_digits: last4,
                    is_default: is_def.unwrap_or(false),
                }
            })
            .collect())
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
                       "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(id)
            .bind(amount)
            .bind(status)
            .bind(downloadable_link)
            .bind(invoice_number)
            .execute(&self.pool)
            .await?;
            return Ok(id);
        }

        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BillingInvoice"
               (_id, version, "projectId", amount, "currencyCode", "downloadableLink",
                status, "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber")
               VALUES ($1, 1, $2, ($3::float8)::numeric, $4, $5, $6, $7, $8, $9, $10, $11)"#,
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

    /// Looks up a `"PromoCode"` by its `"promoCodeId"`.
    pub async fn find_promo_code(
        &self,
        promo_code_id: &str,
    ) -> Result<Option<PromoCodeRecord>, sqlx::Error> {
        type PromoCodeRow = (Uuid, String, Option<String>, bool, Option<Uuid>);
        let row: Option<PromoCodeRow> = sqlx::query_as(
            r#"SELECT _id, "promoCodeId", "planType", "isPromoCodeUsed", "projectId"
               FROM "PromoCode"
               WHERE "promoCodeId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(promo_code_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(id, code, plan_type, is_used, project_id)| PromoCodeRecord {
                id,
                promo_code_id: code,
                plan_type,
                is_used,
                project_id,
            },
        ))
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

    /// Updates a project's Stripe subscription status (primary or metered).
    pub async fn update_subscription_status_by_id(
        &self,
        subscription_id: &str,
        status: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let primary = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionStatus" = $2,
                   "paymentFailedDate" = CASE WHEN $2 IN ('past_due', 'unpaid', 'incomplete_expired') THEN COALESCE("paymentFailedDate", $3) ELSE NULL END,
                   "paymentSuccessDate" = CASE WHEN $2 IN ('active', 'trialing') THEN $3 ELSE "paymentSuccessDate" END,
                   "updatedAt" = NOW()
               WHERE "paymentProviderSubscriptionId" = $1 AND "deletedAt" IS NULL"#,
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
               WHERE "paymentProviderMeteredSubscriptionId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(primary.rows_affected() + metered.rows_affected())
    }

    /// Marks trials whose `"trialEndsAt" <= now` and status is still `'trialing'` as `'past_due'`.
    pub async fn check_trial_expiry(&self, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionStatus" = 'past_due',
                   "paymentFailedDate" = COALESCE("paymentFailedDate", $1),
                   "updatedAt" = NOW()
               WHERE "deletedAt" IS NULL
                 AND "paymentProviderSubscriptionStatus" = 'trialing'
                 AND "trialEndsAt" IS NOT NULL
                 AND "trialEndsAt" <= $1"#,
        )
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Reconciles subscription statuses from `provider` (if provided) plus expired trials.
    pub async fn check_subscription_statuses(
        &self,
        provider: Option<&dyn BillingProvider>,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let mut updated = self
            .check_trial_expiry(now)
            .await
            .map_err(billing_err_str)?;
        let Some(provider) = provider else {
            return Ok(updated);
        };
        let mut starting_after: Option<String> = None;
        loop {
            let page = provider
                .list_subscription_statuses(starting_after.as_deref(), 100)
                .await
                .map_err(billing_err_str)?;
            for entry in &page.subscriptions {
                updated += self
                    .update_subscription_status_by_id(&entry.id, entry.status.as_str(), now)
                    .await
                    .map_err(billing_err_str)?;
            }
            let last_id = page.subscriptions.last().map(|s| s.id.clone());
            if !page.has_more || last_id.is_none() {
                break;
            }
            starting_after = last_id;
        }
        Ok(updated)
    }

    /// Fills NULL `"Project"."planName"` rows from `"paymentProviderPlanId"` (or `"Free"`).
    pub async fn populate_missing_plan_names(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "planName" = COALESCE(NULLIF(TRIM("paymentProviderPlanId"), ''), 'Free'),
                   "updatedAt" = NOW()
               WHERE "planName" IS NULL AND "deletedAt" IS NULL"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Fills NULL `"Project"."paymentProviderSubscriptionSeats"` from distinct accepted `"TeamMember"` count.
    pub async fn update_team_members_if_null(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project" p
               SET "paymentProviderSubscriptionSeats" = GREATEST(
                       1,
                       COALESCE(
                           (SELECT COUNT(DISTINCT tm."userId")::int
                            FROM "TeamMember" tm
                            WHERE tm."projectId" = p._id AND tm."deletedAt" IS NULL),
                           1
                       )
                   ),
                   "updatedAt" = NOW()
               WHERE p."paymentProviderSubscriptionSeats" IS NULL
                 AND p."deletedAt" IS NULL"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Increments `"unpaidSubscriptionNotificationCount"` on overdue projects.
    pub async fn process_overdue_subscriptions(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "unpaidSubscriptionNotificationCount" = COALESCE("unpaidSubscriptionNotificationCount", 0) + 1,
                   "updatedAt" = NOW()
               WHERE "deletedAt" IS NULL
                 AND "paymentProviderSubscriptionStatus" IN ('past_due', 'unpaid', 'incomplete_expired')"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Syncs one project's seat count from `"TeamMember"` to `"Project"` and optionally Stripe.
    pub async fn sync_project_seats(
        &self,
        project_id: Uuid,
        provider: Option<&dyn BillingProvider>,
    ) -> Result<u64, String> {
        let seats: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await
        .map_err(billing_err_str)?;
        let seats_u64 = u64::try_from(seats.max(1)).unwrap_or(1);
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionSeats" = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(i32::try_from(seats_u64).unwrap_or(i32::MAX))
        .execute(&self.pool)
        .await
        .map_err(billing_err_str)?;

        if let (Some(prov), Some(proj)) = (
            provider,
            self.get_project_billing(project_id)
                .await
                .map_err(billing_err_str)?,
        ) {
            if let (Some(sub_id), Some(plan_id)) = (proj.subscription_id, proj.plan_id) {
                prov.change_quantity(&sub_id, seats_u64, &plan_id)
                    .await
                    .map_err(billing_err_str)?;
            }
        }
        Ok(seats_u64)
    }

    /// Updates active monitor count meters on `"Project"` for `project_id` (or all projects when `None`).
    pub async fn report_active_monitor_usage(
        &self,
        project_id: Option<Uuid>,
    ) -> Result<u64, sqlx::Error> {
        let project_ids: Vec<Uuid> = match project_id {
            Some(pid) => vec![pid],
            None => sqlx::query_scalar(
                r#"SELECT _id FROM "Project" WHERE "deletedAt" IS NULL ORDER BY "createdAt" ASC"#,
            )
            .fetch_all(&self.pool)
            .await?,
        };
        let mut updated = 0u64;
        for pid in project_ids {
            let count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "Monitor"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND "disableActiveMonitoring" = false
                     AND "isArchived" = false"#,
            )
            .bind(pid)
            .fetch_one(&self.pool)
            .await?;
            let count_i32 = i32::try_from(count).unwrap_or(i32::MAX);
            sqlx::query(
                r#"UPDATE "Project"
                   SET "currentActiveMonitorsCount" = $2,
                       "paymentProviderActiveMonitorsCount" = $2,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(count_i32)
            .execute(&self.pool)
            .await?;
            updated += 1;
        }
        Ok(updated)
    }

    /// Marks unreported `"TelemetryUsageBilling"` rows as reported and returns count processed.
    pub async fn report_telemetry_metered_plan(
        &self,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "TelemetryUsageBilling"
               SET "isReportedToBillingProvider" = true,
                   "reportedToBillingProviderAt" = $1,
                   "updatedAt" = NOW()
               WHERE "isReportedToBillingProvider" = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Dispatches a verified Stripe webhook event to PostgreSQL billing tables.
    pub async fn apply_webhook_event(
        &self,
        event: &StripeWebhookEvent,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let obj = &event.data["object"];
        match event.event_type.as_str() {
            "payment_method.attached" => {
                if let (Some(cid), Some(pm_id)) = (obj["customer"].as_str(), obj["id"].as_str()) {
                    if let Some(pid) = self.find_project_by_customer_id(cid).await? {
                        let method_type = obj["type"].as_str().unwrap_or("card");
                        let last4 = obj["card"]["last4"].as_str().unwrap_or("0000");
                        self.upsert_payment_method(pid, cid, pm_id, method_type, last4, true, now)
                            .await?;
                    }
                }
            }
            "payment_method.detached" => {
                if let Some(pm_id) = obj["id"].as_str() {
                    self.detach_payment_method(pm_id, now).await?;
                }
            }
            "customer.subscription.updated" | "customer.subscription.deleted" => {
                if let Some(sub_id) = obj["id"].as_str() {
                    let status = obj["status"].as_str().unwrap_or("canceled");
                    self.update_subscription_status_by_id(sub_id, status, now)
                        .await?;
                }
            }
            "invoice.payment_succeeded" | "invoice.payment_failed" => {
                if let (Some(cid), Some(inv_id)) = (obj["customer"].as_str(), obj["id"].as_str()) {
                    if let Some(pid) = self.find_project_by_customer_id(cid).await? {
                        let amount_cents = obj["amount_paid"]
                            .as_i64()
                            .or_else(|| obj["amount_due"].as_i64())
                            .unwrap_or(0);
                        let currency = obj["currency"].as_str().unwrap_or("usd");
                        let link = obj["hosted_invoice_url"]
                            .as_str()
                            .unwrap_or("https://billing.stripe.com");
                        let status = if event.event_type == "invoice.payment_succeeded" {
                            "paid"
                        } else {
                            "open"
                        };
                        self.upsert_invoice(
                            pid,
                            cid,
                            obj["subscription"].as_str(),
                            inv_id,
                            amount_cents as f64 / 100.0,
                            currency,
                            link,
                            status,
                            Some(now),
                            obj["number"].as_str(),
                        )
                        .await?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn row_to_project_billing(row: ProjectBillingRow) -> ProjectBillingRecord {
    ProjectBillingRecord {
        project_id: row.0,
        customer_id: row.1,
        plan_id: row.2,
        plan_name: row.3,
        subscription_id: row.4,
        subscription_status: row.5,
        subscription_seats: row.6,
        has_payment_method: row.7,
        billing_marketplace: row.8,
        trial_ends_at: row.9,
    }
}

/// Shared PostgreSQL-backed state for the `/api/billing/*` router.
pub struct PgBillingApiState {
    /// Whether SaaS billing is enabled (`BILLING_ENABLED=true`).
    pub is_billing_enabled: bool,
    /// Stripe webhook signing secret (`BILLING_WEBHOOK_SECRET`).
    pub webhook_secret: String,
    /// Stripe billing provider (optional when client initialization failed).
    pub provider: Option<Arc<dyn BillingProvider>>,
    /// PostgreSQL billing store.
    pub store: Arc<PgBillingStore>,
}

impl fmt::Debug for PgBillingApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgBillingApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

/// Builds the PostgreSQL-backed Billing router (mounted under `/api`).
pub fn build_pg_billing_router(state: Arc<PgBillingApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/billing/webhook", post(pg_billing_webhook))
        .route(
            "/billing/pay-as-you-go-status",
            get(pg_pay_as_you_go_status),
        )
        .route("/billing/customer-balance", get(pg_customer_balance))
        .with_state(state);
    with_callers(router, auth)
}

async fn pg_billing_webhook(
    State(state): State<Arc<PgBillingApiState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return (
            StatusCode::OK,
            Json(serde_json::json!({ "message": "Billing is not enabled" })),
        )
            .into_response();
    }
    if state.webhook_secret.is_empty() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Billing webhook secret is not configured",
        );
    }
    let Some(signature) = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
    else {
        return thrown(StatusCode::BAD_REQUEST, "Missing Stripe signature header");
    };
    if raw_body.is_empty() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Missing raw body for webhook verification",
        );
    }
    let now = Utc::now();
    let event = verify_stripe_webhook_signature(
        &raw_body,
        signature,
        &state.webhook_secret,
        now.timestamp(),
    )
    .ok()
    .and_then(|_| serde_json::from_slice::<StripeWebhookEvent>(&raw_body).ok());
    let Some(event) = event else {
        tracing::error!("A Stripe webhook was refused: not signed by Stripe, or not an event.");
        return unexplained(&headers);
    };
    if let Err(err) = state.store.apply_webhook_event(&event, now).await {
        tracing::error!(%err, "Applying Stripe webhook event to PostgreSQL failed");
        return unexplained(&headers);
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response()
}

async fn pg_pay_as_you_go_status(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    let Some(pid_raw) = session.project_id() else {
        return thrown(StatusCode::BAD_REQUEST, "Project ID is required");
    };
    if !session.is_project_member() && !session.is_master_admin() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "You do not have access to this project",
        );
    }
    if !state.is_billing_enabled {
        return (
            StatusCode::OK,
            Json(serde_json::json!({ "isAllowed": true })),
        )
            .into_response();
    }
    let project_id = Uuid::parse_str(pid_raw).unwrap_or_default();
    match state.store.can_use_pay_as_you_go(project_id).await {
        Ok(is_allowed) => (
            StatusCode::OK,
            Json(serde_json::json!({ "isAllowed": is_allowed })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!(%err, "Reading pay-as-you-go status failed");
            thrown(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to read billing status",
            )
        }
    }
}

async fn pg_customer_balance(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    if !state.is_billing_enabled {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Billing is not enabled for this server",
        );
    }
    if !session.holds_any_of(PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS)
        && !session.is_master_admin()
    {
        return thrown(
            StatusCode::BAD_REQUEST,
            "You need Project Owner, Manage Billing or a billing role to view the billing balance.",
        );
    }
    let Some(pid_raw) = session.project_id() else {
        return thrown(StatusCode::BAD_REQUEST, "findOneById.id is required");
    };
    let project_id = Uuid::parse_str(pid_raw).unwrap_or_default();
    let customer_id = match state.store.get_project_billing(project_id).await {
        Ok(Some(rec)) => rec.customer_id,
        Ok(None) => None,
        Err(err) => {
            tracing::error!(%err, "Reading project billing row failed");
            return unexplained(&headers);
        }
    };
    let Some(cid) = customer_id else {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Payment Provider customer not found",
        );
    };
    let Some(provider) = state.provider.as_ref() else {
        return unexplained(&headers);
    };
    match provider.get_customer_balance(&cid).await {
        Ok(balance_in_cents) => (
            StatusCode::OK,
            Json(serde_json::json!({ "balance": balance_in_cents as f64 / 100.0 })),
        )
            .into_response(),
        Err(BillingError::InvalidInput(message)) => thrown(StatusCode::BAD_REQUEST, &message),
        Err(err) => {
            tracing::error!(error = %err, "Reading a project's Stripe balance failed.");
            unexplained(&headers)
        }
    }
}
