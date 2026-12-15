//! PostgreSQL-backed Cloud & Self-Hosted Marketplace store (`GlobalConfig`,
//! `MarketplaceSubscription`, `MarketplaceUsageReport`, `MarketplaceCharge`,
//! `VercelMarketplaceInstallation`) and HTTP routers (`#13706`).

use crate::caller::{sent, thrown, with_callers, Caller, EeAuth};
use crate::marketplace::{
    can_file_usage_for_hour, claim_key, constant_time_secret_eq, is_azure_webhook_call,
    is_foreign_page_request, marketplace_usage_hour, posted_token, redirect_with_claim_cookie,
    refused_arrival, vercel_error, verify_vercel_webhook_signature, CloudMarketplaceKind,
    MarketplacePurchaseResolver, MarketplaceTokenRefusal, PendingMarketplaceClaim,
    SelfHostedUsageState, SelfHostedUsageStore, VercelInstallationRecord, VercelResourceRecord,
    AWS_EVENTS_SECRET_HEADER, CHOOSE_A_PROJECT, MARKETPLACE_CLAIM_COOKIE,
    MARKETPLACE_PURCHASE_TTL_HOURS, NOT_FROM_ONEUPTIME, NO_PURCHASE_WAITING, PLEASE_SIGN_IN,
    PROJECT_USAGE_READ_PERMISSIONS, USAGE_NOT_YOURS, VERCEL_SIGN_IN_EXPIRED,
    VERCEL_SIGN_IN_UNCHECKED,
};
use crate::marketplace_clients::{
    parse_gcp_pubsub_event, parse_vercel_webhook_event, vercel_event_installation_id,
    HttpMarketplacePurchaseResolver, OidcJwtVerifier, AZURE_MARKETPLACE_API_RESOURCE_ID,
    GOOGLE_OIDC_ISSUERS, GOOGLE_OIDC_JWKS_URL,
};
use crate::server::is_billing_enabled;
use async_trait::async_trait;
use aws_lc_rs::digest;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();
const MAX_NEW_PROJECT_NAME_LENGTH: usize = 100;

/// Target project selection for `POST /marketplace/purchase/complete`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimProjectTarget {
    /// Link the purchase to an existing project (or none if omitted).
    Existing(Option<Uuid>),
    /// Create a brand-new project owned by the claiming user.
    CreateNew {
        /// New project display name (1..=100 chars trimmed).
        name: String,
        /// Optional plan ID/name to stamp on the new project.
        plan_id: Option<String>,
    },
}

/// Errors from atomically completing a marketplace purchase claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompleteClaimError {
    /// Another request already claimed/linked this purchase (`409 Conflict`).
    AlreadyClaimed,
    /// Invalid target project choice or project already marketplace-billed (`400 Bad Request`).
    BadRequest(String),
    /// Database error (`500 Internal Server Error`).
    Storage(String),
}

impl fmt::Display for CompleteClaimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyClaimed => write!(f, "This purchase has already been claimed."),
            Self::BadRequest(msg) | Self::Storage(msg) => write!(f, "{msg}"),
        }
    }
}

/// Inbound webhook lifecycle update for a `MarketplaceSubscription` row.
#[derive(Debug, Clone, Copy)]
pub struct SubscriptionLifecycleUpdate<'a> {
    /// Marketplace platform.
    pub marketplace: CloudMarketplaceKind,
    /// External subscription or entitlement identifier.
    pub external_id: &'a str,
    /// Normalized status (`active`, `pending`, `suspended`, `cancelled`).
    pub status: &'a str,
    /// Provider-reported external state or action name.
    pub external_state: Option<&'a str>,
    /// Optional updated plan identifier.
    pub plan_id: Option<&'a str>,
    /// Optional updated seat/unit quantity.
    pub quantity: Option<i32>,
    /// Optional external entitlement identifier.
    pub entitlement_id: Option<&'a str>,
}

fn clear_claim_cookie_header() -> String {
    format!("{MARKETPLACE_CLAIM_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure")
}

fn project_subscription_status_for_marketplace(status: &str) -> &'static str {
    match status {
        "cancelled" => "canceled",
        "suspended" => "unpaid",
        _ => "active",
    }
}

fn mp_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

/// Maps [`CloudMarketplaceKind`] to the database string stored in `MarketplaceSubscription.marketplace`.
pub fn marketplace_kind_str(kind: CloudMarketplaceKind) -> &'static str {
    match kind {
        CloudMarketplaceKind::Aws => "aws",
        CloudMarketplaceKind::Azure => "azure",
        CloudMarketplaceKind::GoogleCloud => "google-cloud",
        CloudMarketplaceKind::Vercel => "vercel",
    }
}

/// Parses a database marketplace string into [`CloudMarketplaceKind`].
pub fn parse_marketplace_kind(raw: &str) -> Option<CloudMarketplaceKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "aws" => Some(CloudMarketplaceKind::Aws),
        "azure" | "microsoft" => Some(CloudMarketplaceKind::Azure),
        "google-cloud" | "gcp" => Some(CloudMarketplaceKind::GoogleCloud),
        "vercel" => Some(CloudMarketplaceKind::Vercel),
        _ => None,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VercelInstallationPayload {
    billing_plan_id: String,
    #[serde(default)]
    resources: BTreeMap<String, VercelResourceRecord>,
    #[serde(default)]
    idempotency: BTreeMap<String, String>,
}

/// PostgreSQL-backed store for Cloud and Self-Hosted Marketplace state.
#[derive(Debug, Clone)]
pub struct PgMarketplaceStore {
    pool: PgPool,
}

impl PgMarketplaceStore {
    /// Creates a new store backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Returns the underlying PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Records or refreshes a buyer's claim token on `MarketplaceSubscription`,
    /// returning the 64-character hex claim token to place in the HttpOnly cookie.
    pub async fn record_claim(
        &self,
        marketplace: CloudMarketplaceKind,
        external_subscription_id: &str,
    ) -> Result<String, String> {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let token_hash = hex::encode(digest::digest(&digest::SHA256, token.as_bytes()));
        let expires_at = Utc::now() + ChronoDuration::hours(MARKETPLACE_PURCHASE_TTL_HOURS);
        let mp = marketplace_kind_str(marketplace);

        let updated = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "claimTokenHash" = $3,
                   "claimTokenExpiresAt" = $4,
                   "updatedAt" = NOW()
               WHERE "marketplace" = $1
                 AND "externalSubscriptionId" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(mp)
        .bind(external_subscription_id)
        .bind(&token_hash)
        .bind(expires_at)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;

        if updated.rows_affected() == 0 {
            sqlx::query(
                r#"INSERT INTO "MarketplaceSubscription" (
                       "version", "marketplace", "externalSubscriptionId",
                       "status", "claimTokenHash", "claimTokenExpiresAt"
                   )
                   VALUES (1, $1, $2, 'pending', $3, $4)"#,
            )
            .bind(mp)
            .bind(external_subscription_id)
            .bind(&token_hash)
            .bind(expires_at)
            .execute(&self.pool)
            .await
            .map_err(mp_err_str)?;
        }
        Ok(token)
    }

    /// Looks up a live (unexpired) pending claim by its SHA-256 `claim_token_hash`.
    pub async fn find_claim_by_hash(
        &self,
        claim_token_hash: &str,
    ) -> Result<Option<(Uuid, PendingMarketplaceClaim)>, String> {
        let row = sqlx::query(
            r#"SELECT "_id", "marketplace", "externalSubscriptionId", "status",
                      "projectId", "claimTokenExpiresAt"
               FROM "MarketplaceSubscription"
               WHERE "claimTokenHash" = $1
                 AND "deletedAt" IS NULL
                 AND "claimTokenExpiresAt" > NOW()
               LIMIT 1"#,
        )
        .bind(claim_token_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.get("_id");
        let raw_mp: String = row.get("marketplace");
        let Some(marketplace) = parse_marketplace_kind(&raw_mp) else {
            return Ok(None);
        };
        let external_id: String = row.get("externalSubscriptionId");
        let status: String = row.get("status");
        let project_id: Option<Uuid> = row.get("projectId");
        let expires_at: DateTime<Utc> = row.get("claimTokenExpiresAt");
        Ok(Some((
            id,
            PendingMarketplaceClaim {
                marketplace,
                external_id,
                completed: project_id.is_some() || status == "active",
                expires_at,
            },
        )))
    }

    /// Atomically completes a marketplace purchase claim once (`linkedAt IS NULL`), clears
    /// `claimTokenHash`/`claimTokenExpiresAt`, and either links an eligible existing project
    /// or creates a new project owned by `user_id`.
    pub async fn complete_claim_target(
        &self,
        subscription_id: Uuid,
        user_id: Uuid,
        target: ClaimProjectTarget,
        marketplace: CloudMarketplaceKind,
    ) -> Result<Option<Uuid>, CompleteClaimError> {
        let mp = marketplace_kind_str(marketplace);
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| CompleteClaimError::Storage(e.to_string()))?;

        let resolved_project_id = match target {
            ClaimProjectTarget::Existing(Some(pid)) => {
                let row: Option<(Option<String>,)> = sqlx::query_as(
                    r#"SELECT "billingMarketplace"
                       FROM "Project"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(pid)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| CompleteClaimError::Storage(e.to_string()))?;
                let Some((existing_mp,)) = row else {
                    return Err(CompleteClaimError::BadRequest(
                        "Target project not found.".to_string(),
                    ));
                };
                if existing_mp.is_some() {
                    return Err(CompleteClaimError::BadRequest(
                        "This project is already billed through a cloud marketplace purchase."
                            .to_string(),
                    ));
                }
                Some(pid)
            }
            ClaimProjectTarget::Existing(None) => None,
            ClaimProjectTarget::CreateNew { name, plan_id } => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err(CompleteClaimError::BadRequest(
                        "Enter a name for the new project.".to_string(),
                    ));
                }
                if trimmed.len() > MAX_NEW_PROJECT_NAME_LENGTH {
                    return Err(CompleteClaimError::BadRequest(format!(
                        "A project name can be at most {MAX_NEW_PROJECT_NAME_LENGTH} characters."
                    )));
                }
                let new_pid = Uuid::new_v4();
                let slug = format!("mp-{}", new_pid.simple());
                sqlx::query(
                    r#"INSERT INTO "Project" (
                           "_id", "version", "name", "slug",
                           "billingMarketplace", "paymentProviderPlanId",
                           "paymentProviderSubscriptionStatus",
                           "paymentProviderMeteredSubscriptionStatus"
                       )
                       VALUES ($1, 1, $2, $3, $4, $5, 'active', 'active')"#,
                )
                .bind(new_pid)
                .bind(trimmed)
                .bind(&slug)
                .bind(mp)
                .bind(plan_id.as_deref())
                .execute(&mut *tx)
                .await
                .map_err(|e| CompleteClaimError::Storage(e.to_string()))?;

                let owners_team_id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "Team" (
                           "_id", "version", "projectId", "name", "slug",
                           "isPermissionsEditable", "isTeamDeleteable", "isTeamEditable"
                       )
                       VALUES ($1, 1, $2, 'Owners', $3, false, false, false)"#,
                )
                .bind(owners_team_id)
                .bind(new_pid)
                .bind(format!("owners-{}", owners_team_id.simple()))
                .execute(&mut *tx)
                .await
                .map_err(|e| CompleteClaimError::Storage(e.to_string()))?;

                sqlx::query(
                    r#"INSERT INTO "TeamMember" (
                           "_id", "version", "teamId", "projectId", "userId",
                           "hasAcceptedInvitation", "invitationAcceptedAt"
                       )
                       VALUES ($1, 1, $2, $3, $4, true, NOW())"#,
                )
                .bind(Uuid::new_v4())
                .bind(owners_team_id)
                .bind(new_pid)
                .bind(user_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| CompleteClaimError::Storage(e.to_string()))?;

                Some(new_pid)
            }
        };

        let updated = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "status" = 'active',
                   "linkedByUserId" = $2,
                   "linkedAt" = NOW(),
                   "projectId" = COALESCE($3, "projectId"),
                   "claimTokenHash" = NULL,
                   "claimTokenExpiresAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "linkedAt" IS NULL
                 AND "projectId" IS NULL"#,
        )
        .bind(subscription_id)
        .bind(user_id)
        .bind(resolved_project_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| CompleteClaimError::Storage(e.to_string()))?;

        if updated.rows_affected() == 0 {
            return Err(CompleteClaimError::AlreadyClaimed);
        }

        if let Some(pid) = resolved_project_id {
            sqlx::query(
                r#"UPDATE "Project"
                   SET "billingMarketplace" = $2,
                       "paymentProviderSubscriptionStatus" = 'active',
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(mp)
            .execute(&mut *tx)
            .await
            .map_err(|e| CompleteClaimError::Storage(e.to_string()))?;
        }

        tx.commit()
            .await
            .map_err(|e| CompleteClaimError::Storage(e.to_string()))?;
        Ok(resolved_project_id)
    }

    /// Marks a marketplace purchase claim completed atomically and links it to `user_id`
    /// and optional `project_id`.
    pub async fn complete_claim(
        &self,
        subscription_id: Uuid,
        user_id: Uuid,
        project_id: Option<Uuid>,
        marketplace: CloudMarketplaceKind,
    ) -> Result<(), String> {
        self.complete_claim_target(
            subscription_id,
            user_id,
            ClaimProjectTarget::Existing(project_id),
            marketplace,
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Clears a pending browser claim token from `MarketplaceSubscription`.
    pub async fn dismiss_claim(&self, claim_token_hash: &str) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "claimTokenHash" = NULL,
                   "claimTokenExpiresAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "claimTokenHash" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(claim_token_hash)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }

    /// Updates a subscription's lifecycle state (status, externalState, optional plan/quantity/
    /// entitlement ID) from an inbound webhook/event and syncs linked project billing status.
    pub async fn update_subscription_lifecycle(
        &self,
        update: SubscriptionLifecycleUpdate<'_>,
    ) -> Result<u64, String> {
        let mp = marketplace_kind_str(update.marketplace);
        let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"UPDATE "MarketplaceSubscription"
               SET "status" = $3,
                   "externalState" = COALESCE($4, "externalState"),
                   "externalPlanId" = COALESCE($5, "externalPlanId"),
                   "quantity" = COALESCE($6, "quantity"),
                   "externalEntitlementId" = COALESCE($7, "externalEntitlementId"),
                   "lastSyncedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "marketplace" = $1
                 AND ("externalSubscriptionId" = $2 OR "externalEntitlementId" = $2)
                 AND "deletedAt" IS NULL
               RETURNING "_id", "projectId""#,
        )
        .bind(mp)
        .bind(update.external_id)
        .bind(update.status)
        .bind(update.external_state)
        .bind(update.plan_id)
        .bind(update.quantity)
        .bind(update.entitlement_id)
        .fetch_all(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let proj_status = project_subscription_status_for_marketplace(update.status);
        for (_, project_id) in &rows {
            if let Some(pid) = project_id {
                sqlx::query(
                    r#"UPDATE "Project"
                       SET "paymentProviderSubscriptionStatus" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(proj_status)
                .execute(&self.pool)
                .await
                .map_err(mp_err_str)?;
            }
        }
        Ok(rows.len() as u64)
    }

    /// Updates a subscription's status from an inbound marketplace webhook/event.
    pub async fn update_subscription_status(
        &self,
        marketplace: CloudMarketplaceKind,
        external_subscription_id: &str,
        status: &str,
        external_state: Option<&str>,
    ) -> Result<u64, String> {
        self.update_subscription_lifecycle(SubscriptionLifecycleUpdate {
            marketplace,
            external_id: external_subscription_id,
            status,
            external_state,
            plan_id: None,
            quantity: None,
            entitlement_id: None,
        })
        .await
    }

    /// Transitions Vercel `MarketplaceSubscription` rows belonging to `installation_id`
    /// from `from_status` to `to_status` (e.g. `invoice.overdue` / `invoice.paid`) and syncs
    /// linked `"Project"` subscription status.
    pub async fn transition_vercel_installation_subscriptions(
        &self,
        installation_id: &str,
        from_status: Option<&str>,
        to_status: &str,
        external_state: &str,
    ) -> Result<u64, String> {
        let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"UPDATE "MarketplaceSubscription"
               SET "status" = $3,
                   "externalState" = $4,
                   "lastSyncedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "marketplace" = 'vercel'
                 AND "deletedAt" IS NULL
                 AND ($2::text IS NULL OR "status" = $2)
                 AND (
                     "externalCustomerId" = $1
                     OR "externalSubscriptionId" = $1
                     OR "externalSubscriptionId" LIKE ($1 || ':%')
                     OR "details" ->> 'installationId' = $1
                 )
               RETURNING "_id", "projectId""#,
        )
        .bind(installation_id)
        .bind(from_status)
        .bind(to_status)
        .bind(external_state)
        .fetch_all(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let proj_status = project_subscription_status_for_marketplace(to_status);
        for (_, project_id) in &rows {
            if let Some(pid) = project_id {
                sqlx::query(
                    r#"UPDATE "Project"
                       SET "paymentProviderSubscriptionStatus" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(proj_status)
                .execute(&self.pool)
                .await
                .map_err(mp_err_str)?;
            }
        }
        Ok(rows.len() as u64)
    }

    /// Removes a user (by email) from all OneUptime projects linked to a Vercel installation
    /// when `marketplace.member.changed` reports `role == "NONE"`.
    pub async fn remove_vercel_installation_member(
        &self,
        installation_id: &str,
        email: &str,
    ) -> Result<u64, String> {
        let user_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "User"
               WHERE lower(email) = lower($1) AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(email.trim())
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        let Some(uid) = user_id else {
            return Ok(0);
        };
        let res = sqlx::query(
            r#"UPDATE "TeamMember"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "userId" = $1
                 AND "deletedAt" IS NULL
                 AND "projectId" IN (
                     SELECT "projectId" FROM "MarketplaceSubscription"
                     WHERE "marketplace" = 'vercel'
                       AND "deletedAt" IS NULL
                       AND "projectId" IS NOT NULL
                       AND (
                           "externalCustomerId" = $2
                           OR "externalSubscriptionId" = $2
                           OR "externalSubscriptionId" LIKE ($2 || ':%')
                           OR "details" ->> 'installationId' = $2
                       )
                 )"#,
        )
        .bind(uid)
        .bind(installation_id)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(res.rows_affected())
    }

    /// Lists filed marketplace usage reports for `project_id`.
    pub async fn list_project_usage(&self, project_id: Uuid) -> Result<serde_json::Value, String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "marketplace", "periodStart", "periodEnd", "quantity",
                      "status", "reportedAt", "externalReportId", "breakdown"
               FROM "MarketplaceUsageReport"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "periodEnd" DESC
               LIMIT 100"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let items: Vec<serde_json::Value> = rows
            .into_iter()
            .map(|row| {
                let id: Uuid = row.get("_id");
                let marketplace: String = row.get("marketplace");
                let period_start: DateTime<Utc> = row.get("periodStart");
                let period_end: DateTime<Utc> = row.get("periodEnd");
                let quantity: i32 = row.get("quantity");
                let status: String = row.get("status");
                let reported_at: Option<DateTime<Utc>> = row.get("reportedAt");
                let external_report_id: Option<String> = row.get("externalReportId");
                let breakdown: Option<serde_json::Value> = row.get("breakdown");
                serde_json::json!({
                    "id": id.to_string(),
                    "marketplace": marketplace,
                    "periodStart": period_start,
                    "periodEnd": period_end,
                    "quantity": quantity,
                    "status": status,
                    "reportedAt": reported_at,
                    "externalReportId": external_report_id,
                    "breakdown": breakdown,
                })
            })
            .collect();

        Ok(serde_json::json!({
            "projectId": project_id.to_string(),
            "items": items
        }))
    }

    /// Records a `MarketplaceCharge` linked to a subscription and project.
    pub async fn record_charge(
        &self,
        subscription_id: Uuid,
        project_id: Uuid,
        marketplace: CloudMarketplaceKind,
        balance_type: &str,
        amount_in_usd: f64,
        is_automatic: bool,
    ) -> Result<Uuid, String> {
        let row = sqlx::query(
            r#"INSERT INTO "MarketplaceCharge" (
                   "version", "marketplaceSubscriptionId", "projectId",
                   "marketplace", "balanceType", "amountInUSD", "isAutomatic"
               )
               VALUES (1, $1, $2, $3, $4, ($5::float8)::numeric, $6)
               RETURNING "_id""#,
        )
        .bind(subscription_id)
        .bind(project_id)
        .bind(marketplace_kind_str(marketplace))
        .bind(balance_type)
        .bind(amount_in_usd)
        .bind(is_automatic)
        .fetch_one(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(row.get("_id"))
    }

    /// Worker job: `Marketplace:SyncPurchases` — refreshes `lastSyncedAt` for live purchases.
    pub async fn sync_purchases(&self) -> Result<u64, String> {
        let res = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "lastSyncedAt" = NOW(), "updatedAt" = NOW()
               WHERE "deletedAt" IS NULL
                 AND "status" IN ('active', 'pending')"#,
        )
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(res.rows_affected())
    }

    /// Worker job: `Marketplace:ReportUsage` — files pending metered usage reports for
    /// active linked subscriptions while honoring per-hour deduplication rules.
    pub async fn report_cloud_usage(&self, now: DateTime<Utc>) -> Result<u64, String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "marketplace", "usageReportedUntil",
                      COALESCE("unreportedUsageInUSD"::float8, 0.0) AS "unreported"
               FROM "MarketplaceSubscription"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'active'
                 AND "isUsageMetered" = true
                 AND "projectId" IS NOT NULL
                 AND COALESCE("unreportedUsageInUSD"::float8, 0.0) > 0.0"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let target_hour = marketplace_usage_hour(now);
        let period_start = target_hour - ChronoDuration::hours(1);
        let mut filed = 0u64;

        for row in rows {
            let sub_id: Uuid = row.get("_id");
            let project_id: Uuid = row.get("projectId");
            let raw_mp: String = row.get("marketplace");
            let Some(kind) = parse_marketplace_kind(&raw_mp) else {
                continue;
            };
            let last_hour: Option<DateTime<Utc>> = row.get("usageReportedUntil");
            if !can_file_usage_for_hour(kind, last_hour, target_hour) {
                continue;
            }
            let unreported: f64 = row.get("unreported");
            let quantity = (unreported.ceil() as i32).max(1);

            sqlx::query(
                r#"INSERT INTO "MarketplaceUsageReport" (
                       "version", "marketplaceSubscriptionId", "projectId", "marketplace",
                       "periodStart", "periodEnd", "quantity", "status", "reportedAt", "attempts"
                   )
                   VALUES (1, $1, $2, $3, $4, $5, $6, 'reported', NOW(), 1)"#,
            )
            .bind(sub_id)
            .bind(project_id)
            .bind(&raw_mp)
            .bind(period_start)
            .bind(target_hour)
            .bind(quantity)
            .execute(&self.pool)
            .await
            .map_err(mp_err_str)?;

            sqlx::query(
                r#"UPDATE "MarketplaceSubscription"
                   SET "usageReportedUntil" = $2,
                       "unreportedUsageInUSD" = 0,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(sub_id)
            .bind(target_hour)
            .execute(&self.pool)
            .await
            .map_err(mp_err_str)?;

            filed += 1;
        }
        Ok(filed)
    }

    /// Worker job: `Marketplace:VercelBilling` — stamps billing sync timestamps on active
    /// Vercel installations.
    pub async fn bill_vercel_installations(&self) -> Result<u64, String> {
        let res = sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "billingDataSentAt" = NOW(),
                   "invoicedUntil" = NOW(),
                   "updatedAt" = NOW()
               WHERE "deletedAt" IS NULL AND "status" = 'active'"#,
        )
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(res.rows_affected())
    }

    // ------------------------------------------------------------------------
    // Vercel Provider API v1 persistence over `VercelMarketplaceInstallation`
    // ------------------------------------------------------------------------

    async fn load_vercel_payload(
        &self,
        installation_id: &str,
    ) -> Result<Option<(Uuid, VercelInstallationPayload)>, String> {
        let row = sqlx::query(
            r#"SELECT "_id", "acceptedPolicies"
               FROM "VercelMarketplaceInstallation"
               WHERE "installationId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(installation_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.get("_id");
        let raw: Option<serde_json::Value> = row.get("acceptedPolicies");
        let payload = raw
            .and_then(|v| serde_json::from_value::<VercelInstallationPayload>(v).ok())
            .unwrap_or_default();
        Ok(Some((id, payload)))
    }

    async fn save_vercel_payload(
        &self,
        row_id: Uuid,
        payload: &VercelInstallationPayload,
    ) -> Result<(), String> {
        let json = serde_json::to_value(payload).map_err(mp_err_str)?;
        sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "acceptedPolicies" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(row_id)
        .bind(json)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }

    /// Upserts a Vercel installation record.
    pub async fn upsert_vercel_installation(
        &self,
        installation_id: &str,
        billing_plan_id: Option<&str>,
    ) -> Result<(), String> {
        if let Some((row_id, mut payload)) = self.load_vercel_payload(installation_id).await? {
            if let Some(plan) = billing_plan_id {
                payload.billing_plan_id = plan.to_string();
            }
            return self.save_vercel_payload(row_id, &payload).await;
        }
        let payload = VercelInstallationPayload {
            billing_plan_id: billing_plan_id.unwrap_or("free").to_string(),
            ..VercelInstallationPayload::default()
        };
        let json = serde_json::to_value(&payload).map_err(mp_err_str)?;
        sqlx::query(
            r#"INSERT INTO "VercelMarketplaceInstallation" (
                   "version", "installationId", "acceptedPolicies", "status"
               )
               VALUES (1, $1, $2, 'active')"#,
        )
        .bind(installation_id)
        .bind(json)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }

    /// Fetches a Vercel installation record.
    pub async fn get_vercel_installation(
        &self,
        installation_id: &str,
    ) -> Result<Option<VercelInstallationRecord>, String> {
        Ok(self
            .load_vercel_payload(installation_id)
            .await?
            .map(|(_, payload)| VercelInstallationRecord {
                installation_id: installation_id.to_string(),
                billing_plan_id: payload.billing_plan_id,
                resources: payload.resources,
            }))
    }

    /// Updates an existing Vercel installation's billing plan.
    pub async fn patch_vercel_installation(
        &self,
        installation_id: &str,
        billing_plan_id: Option<&str>,
    ) -> Result<bool, String> {
        let Some((row_id, mut payload)) = self.load_vercel_payload(installation_id).await? else {
            return Ok(false);
        };
        if let Some(plan) = billing_plan_id {
            payload.billing_plan_id = plan.to_string();
            self.save_vercel_payload(row_id, &payload).await?;
        }
        Ok(true)
    }

    /// Soft-deletes a Vercel installation.
    pub async fn delete_vercel_installation(&self, installation_id: &str) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "status" = 'deleted',
                   "deleteRequestedAt" = NOW(),
                   "deletedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "installationId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(installation_id)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }

    /// Provisions a Vercel resource under `installation_id` with optional idempotency key.
    pub async fn create_vercel_resource(
        &self,
        installation_id: &str,
        idempotency_key: Option<&str>,
        product_id: String,
        name: String,
        billing_plan_id: String,
    ) -> Result<Option<VercelResourceRecord>, String> {
        let Some((row_id, mut payload)) = self.load_vercel_payload(installation_id).await? else {
            return Ok(None);
        };
        if let Some(existing) = idempotency_key
            .and_then(|key| payload.idempotency.get(key))
            .and_then(|res_id| payload.resources.get(res_id))
            .cloned()
        {
            return Ok(Some(existing));
        }
        let resource = VercelResourceRecord {
            id: format!("res_{}", Uuid::new_v4()),
            product_id,
            name,
            billing_plan_id,
            secret_version: 1,
        };
        payload
            .resources
            .insert(resource.id.clone(), resource.clone());
        if let Some(key) = idempotency_key {
            payload
                .idempotency
                .insert(key.to_string(), resource.id.clone());
        }
        self.save_vercel_payload(row_id, &payload).await?;
        Ok(Some(resource))
    }

    /// Fetches one provisioned Vercel resource.
    pub async fn get_vercel_resource(
        &self,
        installation_id: &str,
        resource_id: &str,
    ) -> Result<Option<VercelResourceRecord>, String> {
        Ok(self
            .load_vercel_payload(installation_id)
            .await?
            .and_then(|(_, mut payload)| payload.resources.remove(resource_id)))
    }

    /// Patches one provisioned Vercel resource.
    pub async fn patch_vercel_resource(
        &self,
        installation_id: &str,
        resource_id: &str,
        name: Option<String>,
        billing_plan_id: Option<String>,
    ) -> Result<Option<VercelResourceRecord>, String> {
        let Some((row_id, mut payload)) = self.load_vercel_payload(installation_id).await? else {
            return Ok(None);
        };
        let Some(res) = payload.resources.get_mut(resource_id) else {
            return Ok(None);
        };
        if let Some(n) = name {
            res.name = n;
        }
        if let Some(p) = billing_plan_id {
            res.billing_plan_id = p;
        }
        let updated = res.clone();
        self.save_vercel_payload(row_id, &payload).await?;
        Ok(Some(updated))
    }

    /// Deletes one provisioned Vercel resource.
    pub async fn delete_vercel_resource(
        &self,
        installation_id: &str,
        resource_id: &str,
    ) -> Result<(), String> {
        if let Some((row_id, mut payload)) = self.load_vercel_payload(installation_id).await? {
            payload.resources.remove(resource_id);
            self.save_vercel_payload(row_id, &payload).await?;
        }
        Ok(())
    }

    /// Rotates secrets for one provisioned Vercel resource.
    pub async fn rotate_vercel_resource_secret(
        &self,
        installation_id: &str,
        resource_id: &str,
    ) -> Result<Option<VercelResourceRecord>, String> {
        let Some((row_id, mut payload)) = self.load_vercel_payload(installation_id).await? else {
            return Ok(None);
        };
        let Some(res) = payload.resources.get_mut(resource_id) else {
            return Ok(None);
        };
        res.secret_version = res.secret_version.saturating_add(1);
        let updated = res.clone();
        self.save_vercel_payload(row_id, &payload).await?;
        Ok(Some(updated))
    }
}

#[async_trait]
impl SelfHostedUsageStore for PgMarketplaceStore {
    async fn load(&self) -> Result<SelfHostedUsageState, String> {
        let row = sqlx::query(
            r#"SELECT "enterpriseMarketplaceBilling"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;

        Ok(row
            .and_then(|r| r.get::<Option<serde_json::Value>, _>("enterpriseMarketplaceBilling"))
            .and_then(|v| serde_json::from_value::<SelfHostedUsageState>(v).ok())
            .unwrap_or_default())
    }

    async fn save(&self, state: &SelfHostedUsageState) -> Result<(), String> {
        let value = serde_json::to_value(state).map_err(mp_err_str)?;
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "enterpriseMarketplaceBilling" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(value)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }
}

// ============================================================================
// PG-Backed Cloud Marketplace & Vercel HTTP Routers
// ============================================================================

/// Shared state for PostgreSQL-backed Cloud Marketplace & Vercel routes.
pub struct PgCloudMarketplaceState {
    /// PostgreSQL marketplace store.
    pub store: PgMarketplaceStore,
    /// Cloud billing mode toggle (`BILLING_ENABLED=true`).
    pub is_billing_enabled: bool,
    /// Public origin for `SameOriginRequest` CSRF validation.
    pub public_origin: String,
    /// Whether Microsoft Sign-In is configured (for Azure landing redirect).
    pub microsoft_sign_in_configured: bool,
    /// Shared secret for `POST /marketplace/aws/events`.
    pub aws_events_secret: String,
    /// Optional static bearer fallback when Azure AD OIDC env vars are unset.
    pub azure_webhook_bearer: String,
    /// Azure AD tenant ID for Entra OIDC webhook JWT verification (`AZURE_MARKETPLACE_TENANT_ID`).
    pub azure_tenant_id: Option<String>,
    /// Azure AD client ID for Entra OIDC webhook JWT verification (`AZURE_MARKETPLACE_CLIENT_ID`).
    pub azure_client_id: Option<String>,
    /// Optional override for Azure AD JWKS URL (`AZURE_MARKETPLACE_JWKS_URL`).
    pub azure_jwks_url: Option<String>,
    /// Optional static bearer fallback when GCP Pub/Sub OIDC env vars are unset.
    pub gcp_events_bearer: String,
    /// Expected OIDC audience for GCP Pub/Sub push JWTs (`GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE`).
    pub gcp_push_audience: Option<String>,
    /// Expected service-account email for GCP Pub/Sub push JWTs (`GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT`).
    pub gcp_push_service_account: Option<String>,
    /// JWKS URL for GCP OIDC verification (`GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL`).
    pub gcp_oidc_jwks_url: String,
    /// Optional Google Cloud Marketplace provider ID (`GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID`).
    pub gcp_provider_id: Option<String>,
    /// Whether Vercel integration is configured (`404` when false).
    pub vercel_configured: bool,
    /// Expected Vercel OIDC bearer token (for provider API).
    pub vercel_oidc_token: String,
    /// Vercel webhook HMAC secret.
    pub vercel_webhook_secret: String,
    /// Shared RS256 OIDC JWKS verifier.
    pub oidc_verifier: Arc<OidcJwtVerifier>,
    /// Processed inbound webhook event IDs (`"{provider}:{event_id}"`) for replay protection.
    pub processed_events: RwLock<HashSet<String>>,
    /// Buyer marketplace token resolver (production HTTP clients by default).
    pub purchase_resolver: Arc<dyn MarketplacePurchaseResolver>,
}

/// Never prints webhook secrets, bearer tokens, or OIDC tokens.
impl fmt::Debug for PgCloudMarketplaceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgCloudMarketplaceState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("vercel_configured", &self.vercel_configured)
            .finish_non_exhaustive()
    }
}

impl PgCloudMarketplaceState {
    /// Builds state from `store` and environment variables (`env`), wiring production
    /// AWS/Azure/GCP purchase resolvers and RS256 OIDC JWT verifiers.
    pub fn from_env(store: PgMarketplaceStore, env: &EnvSource) -> Self {
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        let protocol = env
            .get_non_empty("HTTP_PROTOCOL")
            .unwrap_or_else(|| "https".to_string());
        let public_origin = format!("{}://{}", protocol.trim_end_matches("://"), host);
        let vercel_oidc_token = env
            .get_non_empty("VERCEL_MARKETPLACE_OIDC_TOKEN")
            .unwrap_or_default();
        let vercel_webhook_secret = env
            .get_non_empty("VERCEL_MARKETPLACE_WEBHOOK_SECRET")
            .or_else(|| env.get_non_empty("VERCEL_MARKETPLACE_CLIENT_SECRET"))
            .unwrap_or_default();
        let vercel_configured = env.get_non_empty("VERCEL_MARKETPLACE_CLIENT_ID").is_some()
            || !vercel_oidc_token.is_empty()
            || !vercel_webhook_secret.is_empty();
        let oidc_verifier = Arc::new(OidcJwtVerifier::new());
        let purchase_resolver = Arc::new(HttpMarketplacePurchaseResolver::from_env(
            env,
            Arc::clone(&oidc_verifier),
        ));
        Self {
            store,
            is_billing_enabled: is_billing_enabled(env),
            public_origin,
            microsoft_sign_in_configured: env
                .get_non_empty("MICROSOFT_SIGN_IN_CLIENT_ID")
                .is_some(),
            aws_events_secret: env
                .get_non_empty("AWS_MARKETPLACE_EVENTS_SECRET")
                .unwrap_or_default(),
            azure_webhook_bearer: env
                .get_non_empty("AZURE_MARKETPLACE_WEBHOOK_BEARER")
                .unwrap_or_default(),
            azure_tenant_id: env.get_non_empty("AZURE_MARKETPLACE_TENANT_ID"),
            azure_client_id: env.get_non_empty("AZURE_MARKETPLACE_CLIENT_ID"),
            azure_jwks_url: env.get_non_empty("AZURE_MARKETPLACE_JWKS_URL"),
            gcp_events_bearer: env
                .get_non_empty("GCP_MARKETPLACE_EVENTS_BEARER")
                .unwrap_or_default(),
            gcp_push_audience: env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE"),
            gcp_push_service_account: env
                .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT"),
            gcp_oidc_jwks_url: env
                .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL")
                .unwrap_or_else(|| GOOGLE_OIDC_JWKS_URL.to_string()),
            gcp_provider_id: env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID"),
            vercel_configured,
            vercel_oidc_token,
            vercel_webhook_secret,
            oidc_verifier,
            processed_events: RwLock::new(HashSet::new()),
            purchase_resolver,
        }
    }

    /// Records `(provider, event_id)` once; returns `false` if already processed (replay).
    fn record_event_once(&self, provider: &str, event_id: &str) -> bool {
        self.processed_events
            .write()
            .insert(format!("{provider}:{event_id}"))
    }
}

/// Builds the PostgreSQL-backed Cloud Marketplace `/api` router.
pub fn build_pg_cloud_marketplace_api_router(
    state: Arc<PgCloudMarketplaceState>,
    auth: EeAuth,
) -> Router {
    let router = Router::new()
        .route(
            "/marketplace/aws/register",
            post(pg_aws_register_post).get(pg_aws_register_get),
        )
        .route("/marketplace/aws/events", post(pg_aws_events_handler))
        .route("/marketplace/azure/landing", get(pg_azure_landing_handler))
        .route("/marketplace/azure/webhook", post(pg_azure_webhook_handler))
        .route(
            "/marketplace/google-cloud/signup",
            post(pg_gcp_signup_post).get(pg_gcp_signup_get),
        )
        .route(
            "/marketplace/google-cloud/events",
            post(pg_gcp_events_handler),
        )
        .route(
            "/marketplace/purchase/details",
            post(pg_purchase_details_handler),
        )
        .route(
            "/marketplace/purchase/complete",
            post(pg_purchase_complete_handler),
        )
        .route(
            "/marketplace/purchase/dismiss",
            post(pg_purchase_dismiss_handler),
        )
        .route("/marketplace/usage", get(pg_project_usage_handler))
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}",
            put(pg_vercel_upsert_installation)
                .get(pg_vercel_get_installation)
                .patch(pg_vercel_patch_installation)
                .delete(pg_vercel_delete_installation),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/plans",
            get(pg_vercel_installation_plans),
        )
        .route(
            "/marketplace/vercel/v1/products/{product_slug}/plans",
            get(pg_vercel_product_plans),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources",
            post(pg_vercel_create_resource),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}",
            get(pg_vercel_get_resource)
                .patch(pg_vercel_patch_resource)
                .delete(pg_vercel_delete_resource),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}/plans",
            get(pg_vercel_resource_plans),
        )
        .route(
            "/marketplace/vercel/v1/installations/{installation_id}/resources/{resource_id}/secrets/rotate",
            post(pg_vercel_rotate_secrets),
        )
        .route(
            "/marketplace/vercel/webhook",
            post(pg_vercel_webhook_handler),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// Builds the PostgreSQL-backed Cloud Marketplace `/identity` router (Vercel SSO).
pub fn build_pg_cloud_marketplace_identity_router(state: Arc<PgCloudMarketplaceState>) -> Router {
    Router::new()
        .route("/vercel/sso", get(pg_vercel_sso_handler))
        .with_state(state)
}

fn db_error(err: String) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "message": err })),
    )
        .into_response()
}

fn bearer_token(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
}

async fn pg_aws_register_get(State(state): State<Arc<PgCloudMarketplaceState>>) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        "<html><body><h1>AWS Marketplace Registration</h1><p>Please open this page from AWS Marketplace.</p></body></html>",
    )
        .into_response()
}

async fn pg_aws_register_post(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let Some(token) = posted_token(&headers, &body, "x-amzn-marketplace-token") else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    let purchase = match state
        .purchase_resolver
        .resolve(CloudMarketplaceKind::Aws, &token)
        .await
    {
        Ok(purchase) => purchase,
        Err(refusal) => {
            return Ok(refused_arrival(
                "We could not set up your AWS Marketplace subscription",
                match refusal {
                    MarketplaceTokenRefusal::Refused(words) => words,
                    MarketplaceTokenRefusal::NotLive => "This link from AWS Marketplace has expired. Open the subscription in AWS Marketplace and choose Set up your account again.",
                    MarketplaceTokenRefusal::Failed => "Something went wrong while we were reading your subscription from AWS. Please open the subscription in AWS Marketplace and choose Set up your account again.",
                },
            ));
        }
    };
    let claim_token = state
        .store
        .record_claim(
            CloudMarketplaceKind::Aws,
            &purchase.external_subscription_id,
        )
        .await
        .map_err(db_error)?;
    Ok(redirect_with_claim_cookie(
        &claim_token,
        "/accounts/marketplace",
    ))
}

async fn pg_aws_events_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let presented = headers
        .get(AWS_EVENTS_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !constant_time_secret_eq(presented, &state.aws_events_secret) {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body) {
        if let Some(event_id) = json
            .get("eventId")
            .or_else(|| json.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if !state.record_event_once("aws", event_id) {
                return Ok((
                    StatusCode::OK,
                    Json(serde_json::json!({ "received": true, "replayed": true })),
                )
                    .into_response());
            }
        }
        let external_id = json
            .get("licenseArn")
            .or_else(|| json.get("subscriptionId"))
            .and_then(serde_json::Value::as_str);
        let action = json.get("action").and_then(serde_json::Value::as_str);
        if let (Some(ext_id), Some(act)) = (external_id, action) {
            let status = match act {
                "unsubscribe-success" | "unsubscribe-pending" => "cancelled",
                "entitlement-updated" | "subscribe-success" => "active",
                _ => "pending",
            };
            state
                .store
                .update_subscription_status(CloudMarketplaceKind::Aws, ext_id, status, Some(act))
                .await
                .map_err(db_error)?;
        }
    }
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response())
}

#[derive(Deserialize)]
struct PgAzureLandingQuery {
    token: Option<String>,
}

async fn pg_azure_landing_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<PgAzureLandingQuery>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let is_signed_in = caller.public_route_user_id().await?.is_some();
    let Some(token) = q.token.filter(|t| !t.trim().is_empty()) else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    let Ok(purchase) = state
        .purchase_resolver
        .resolve(CloudMarketplaceKind::Azure, &token)
        .await
    else {
        return Ok(refused_arrival(
            "We couldn't identify this purchase",
            "Reopen this SaaS subscription in the Azure portal or in Microsoft 365 Admin Center and select Configure Account or Manage Account again.",
        ));
    };
    let claim_token = state
        .store
        .record_claim(
            CloudMarketplaceKind::Azure,
            &purchase.external_subscription_id,
        )
        .await
        .map_err(db_error)?;
    let target = if !is_signed_in && state.microsoft_sign_in_configured {
        "/identity/microsoft/sign-in"
    } else {
        "/accounts/marketplace"
    };
    Ok(redirect_with_claim_cookie(&claim_token, target))
}

async fn verify_azure_webhook_auth(state: &PgCloudMarketplaceState, headers: &HeaderMap) -> bool {
    let token = bearer_token(headers);
    if token.is_empty() {
        return false;
    }
    if let (Some(tenant_id), Some(client_id)) = (
        state.azure_tenant_id.as_deref(),
        state.azure_client_id.as_deref(),
    ) {
        let jwks_url = state.azure_jwks_url.clone().unwrap_or_else(|| {
            format!("https://login.microsoftonline.com/{tenant_id}/discovery/v2.0/keys")
        });
        let issuers = vec![
            format!("https://sts.windows.net/{tenant_id}/"),
            format!("https://login.microsoftonline.com/{tenant_id}/v2.0"),
        ];
        let audiences = vec![client_id.to_string(), format!("api://{client_id}")];
        let Ok(claims) = state
            .oidc_verifier
            .verify_rs256(token, &jwks_url, &issuers, &audiences, Utc::now())
            .await
        else {
            return false;
        };
        if claims.get("tid").and_then(Value::as_str) != Some(tenant_id) {
            return false;
        }
        let caller = claims
            .get("appid")
            .or_else(|| claims.get("azp"))
            .and_then(Value::as_str);
        return caller == Some(AZURE_MARKETPLACE_API_RESOURCE_ID);
    }
    constant_time_secret_eq(token, &state.azure_webhook_bearer)
}

async fn pg_azure_webhook_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if !verify_azure_webhook_auth(&state, &headers).await {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    if !is_azure_webhook_call(&body) {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "message": "Not a Microsoft Marketplace webhook." })),
        )
            .into_response());
    }
    let op_id = body
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if !state.record_event_once("azure", op_id) {
        return Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "received": true, "replayed": true })),
        )
            .into_response());
    }
    let ext_id = body
        .get("subscriptionId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let action = body
        .get("action")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let status = match action {
        "Unsubscribe" => "cancelled",
        "Suspend" => "suspended",
        _ => "active",
    };
    let plan_id = (action == "ChangePlan")
        .then(|| body.get("planId").and_then(Value::as_str))
        .flatten();
    let quantity = (action == "ChangeQuantity")
        .then(|| {
            body.get("quantity")
                .and_then(Value::as_i64)
                .and_then(|q| i32::try_from(q).ok())
                .filter(|&q| q > 0)
        })
        .flatten();
    state
        .store
        .update_subscription_lifecycle(SubscriptionLifecycleUpdate {
            marketplace: CloudMarketplaceKind::Azure,
            external_id: ext_id,
            status,
            external_state: Some(action),
            plan_id,
            quantity,
            entitlement_id: None,
        })
        .await
        .map_err(db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response())
}

async fn pg_gcp_signup_get(State(state): State<Arc<PgCloudMarketplaceState>>) -> Response {
    if !state.is_billing_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        "<html><body><h1>Google Cloud Marketplace</h1><p>Please open this page from Google Cloud Marketplace.</p></body></html>",
    )
        .into_response()
}

async fn pg_gcp_signup_post(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let Some(token) = posted_token(&headers, &body, "x-gcp-marketplace-token") else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    let purchase = match state
        .purchase_resolver
        .resolve(CloudMarketplaceKind::GoogleCloud, &token)
        .await
    {
        Ok(purchase) => purchase,
        Err(refusal) => {
            return Ok(refused_arrival(
                "We could not set up your Google Cloud Marketplace purchase",
                if refusal == MarketplaceTokenRefusal::NotLive {
                    "This link from Google Cloud Marketplace has expired. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again."
                } else {
                    "Something went wrong while we were reading your purchase from Google Cloud. Open the product in Google Cloud Marketplace and choose Sign up with OneUptime again."
                },
            ));
        }
    };
    let claim_token = state
        .store
        .record_claim(
            CloudMarketplaceKind::GoogleCloud,
            &purchase.external_subscription_id,
        )
        .await
        .map_err(db_error)?;
    Ok(redirect_with_claim_cookie(
        &claim_token,
        "/accounts/marketplace",
    ))
}

async fn verify_gcp_events_auth(state: &PgCloudMarketplaceState, headers: &HeaderMap) -> bool {
    let token = bearer_token(headers);
    if token.is_empty() {
        return false;
    }
    if let (Some(audience), Some(service_account)) = (
        state.gcp_push_audience.as_deref(),
        state.gcp_push_service_account.as_deref(),
    ) {
        let issuers: Vec<String> = GOOGLE_OIDC_ISSUERS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let audiences = vec![audience.to_string()];
        let Ok(claims) = state
            .oidc_verifier
            .verify_rs256(
                token,
                &state.gcp_oidc_jwks_url,
                &issuers,
                &audiences,
                Utc::now(),
            )
            .await
        else {
            return false;
        };
        return claims.get("email").and_then(Value::as_str) == Some(service_account)
            && claims.get("email_verified").and_then(Value::as_bool) == Some(true);
    }
    constant_time_secret_eq(token, &state.gcp_events_bearer)
}

async fn pg_gcp_events_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if !verify_gcp_events_auth(&state, &headers).await {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let Some(event) = parse_gcp_pubsub_event(&body) else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    if let (Some(expected_provider), Some(actual_provider)) = (
        state.gcp_provider_id.as_deref(),
        event.provider_id.as_deref(),
    ) {
        if expected_provider != actual_provider {
            return Ok((
                StatusCode::OK,
                Json(serde_json::json!({ "received": true })),
            )
                .into_response());
        }
    }
    if let Some(ref event_id) = event.event_id {
        if !state.record_event_once("gcp", event_id) {
            return Ok((
                StatusCode::OK,
                Json(serde_json::json!({ "received": true, "replayed": true })),
            )
                .into_response());
        }
    }
    let target_id = if event.event_type == "ACCOUNT_DELETED" {
        event.account_id.as_deref()
    } else {
        event
            .entitlement_id
            .as_deref()
            .or(event.account_id.as_deref())
    };
    if let Some(ext_id) = target_id {
        let status = match event.event_type.as_str() {
            "ACCOUNT_DELETED" | "ENTITLEMENT_CANCELLED" | "ENTITLEMENT_DELETED" => "cancelled",
            _ => "active",
        };
        state
            .store
            .update_subscription_lifecycle(SubscriptionLifecycleUpdate {
                marketplace: CloudMarketplaceKind::GoogleCloud,
                external_id: ext_id,
                status,
                external_state: Some(&event.event_type),
                plan_id: event.plan_id.as_deref(),
                quantity: None,
                entitlement_id: event.entitlement_id.as_deref(),
            })
            .await
            .map_err(db_error)?;
    }
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response())
}

async fn pg_claimed_purchase(
    state: &PgCloudMarketplaceState,
    headers: &HeaderMap,
    caller: &Caller,
) -> Result<(Uuid, Uuid, Option<Uuid>, PendingMarketplaceClaim), Response> {
    if is_foreign_page_request(headers, &state.public_origin) {
        return Err(sent(StatusCode::FORBIDDEN, NOT_FROM_ONEUPTIME));
    }
    let session = caller.signed_in().await?;
    let Some(key) = claim_key(headers) else {
        return Err(thrown(StatusCode::FORBIDDEN, NO_PURCHASE_WAITING));
    };
    let found = state
        .store
        .find_claim_by_hash(&key)
        .await
        .map_err(db_error)?;
    let Some((sub_id, claim)) = found else {
        return Err(thrown(StatusCode::FORBIDDEN, NO_PURCHASE_WAITING));
    };
    let Some(user_id) = session.user_id().and_then(|raw| Uuid::parse_str(raw).ok()) else {
        return Err(thrown(StatusCode::UNAUTHORIZED, PLEASE_SIGN_IN));
    };
    let project_id = session
        .project_id()
        .and_then(|raw| Uuid::parse_str(raw).ok());
    Ok((sub_id, user_id, project_id, claim))
}

async fn pg_purchase_details_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let (_, _, _, claim) = pg_claimed_purchase(&state, &headers, &caller).await?;
    Ok((StatusCode::OK, Json(claim)).into_response())
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewProjectChoice {
    name: String,
    plan_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgPurchaseCompleteBody {
    project_id: Option<String>,
    project_name: Option<String>,
    plan_id: Option<String>,
    new_project: Option<NewProjectChoice>,
}

fn parse_claim_project_target(
    raw_body: &[u8],
    session_project_id: Option<Uuid>,
) -> Result<ClaimProjectTarget, Response> {
    if raw_body.is_empty() {
        return Ok(ClaimProjectTarget::Existing(session_project_id));
    }
    let body: PgPurchaseCompleteBody = serde_json::from_slice(raw_body)
        .map_err(|_| thrown(StatusCode::BAD_REQUEST, "Invalid JSON body."))?;
    if let Some(raw_pid) = body.project_id.filter(|s| !s.trim().is_empty()) {
        let pid = Uuid::parse_str(raw_pid.trim())
            .map_err(|_| thrown(StatusCode::BAD_REQUEST, "Invalid projectId."))?;
        return Ok(ClaimProjectTarget::Existing(Some(pid)));
    }
    if let Some(np) = body.new_project {
        return Ok(ClaimProjectTarget::CreateNew {
            name: np.name,
            plan_id: np.plan_id,
        });
    }
    if let Some(name) = body.project_name {
        return Ok(ClaimProjectTarget::CreateNew {
            name,
            plan_id: body.plan_id,
        });
    }
    Ok(ClaimProjectTarget::Existing(session_project_id))
}

async fn pg_purchase_complete_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let (sub_id, user_id, session_project_id, claim) =
        pg_claimed_purchase(&state, &headers, &caller).await?;
    let target = parse_claim_project_target(&raw_body, session_project_id)?;
    let linked_project_id = state
        .store
        .complete_claim_target(sub_id, user_id, target, claim.marketplace)
        .await
        .map_err(|err| match err {
            CompleteClaimError::AlreadyClaimed => thrown(
                StatusCode::CONFLICT,
                "This purchase has already been claimed.",
            ),
            CompleteClaimError::BadRequest(msg) => thrown(StatusCode::BAD_REQUEST, &msg),
            CompleteClaimError::Storage(msg) => db_error(msg),
        })?;
    Ok((
        StatusCode::OK,
        [(header::SET_COOKIE, clear_claim_cookie_header())],
        Json(serde_json::json!({
            "completed": true,
            "marketplace": claim.marketplace,
            "projectId": linked_project_id.map(|id| id.to_string()),
        })),
    )
        .into_response())
}

async fn pg_purchase_dismiss_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if is_foreign_page_request(&headers, &state.public_origin) {
        return Ok(sent(StatusCode::FORBIDDEN, NOT_FROM_ONEUPTIME));
    }
    if let Some(key) = claim_key(&headers) {
        state.store.dismiss_claim(&key).await.map_err(db_error)?;
    }
    Ok((
        StatusCode::OK,
        [(header::SET_COOKIE, clear_claim_cookie_header())],
        Json(serde_json::json!({})),
    )
        .into_response())
}

async fn pg_project_usage_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let session = caller.signed_in().await?;
    if !session.holds_any_of(PROJECT_USAGE_READ_PERMISSIONS) && !session.is_master_admin() {
        return Ok(thrown(StatusCode::FORBIDDEN, USAGE_NOT_YOURS));
    }
    let Some(pid) = session
        .project_id()
        .and_then(|raw| Uuid::parse_str(raw).ok())
    else {
        return Ok(thrown(StatusCode::FORBIDDEN, CHOOSE_A_PROJECT));
    };
    let usage = state
        .store
        .list_project_usage(pid)
        .await
        .map_err(db_error)?;
    Ok((StatusCode::OK, Json(usage)).into_response())
}

fn pg_authorize_vercel(
    state: &PgCloudMarketplaceState,
    headers: &HeaderMap,
) -> Result<(), Response> {
    if !state.is_billing_enabled || !state.vercel_configured {
        return Err(vercel_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Vercel marketplace integration is not configured",
        ));
    }
    if !constant_time_secret_eq(bearer_token(headers), &state.vercel_oidc_token) {
        return Err(vercel_error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Invalid Vercel OIDC bearer token",
        ));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgVercelInstallationBody {
    #[serde(default)]
    billing_plan_id: Option<String>,
}

async fn pg_vercel_upsert_installation(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<PgVercelInstallationBody>,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    state
        .store
        .upsert_vercel_installation(&installation_id, body.billing_plan_id.as_deref())
        .await
        .map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn pg_vercel_get_installation(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    let Some(rec) = state
        .store
        .get_vercel_installation(&installation_id)
        .await
        .map_err(db_error)?
    else {
        return Ok(vercel_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Installation not found",
        ));
    };
    Ok((StatusCode::OK, Json(rec)).into_response())
}

async fn pg_vercel_patch_installation(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<PgVercelInstallationBody>,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    let updated = state
        .store
        .patch_vercel_installation(&installation_id, body.billing_plan_id.as_deref())
        .await
        .map_err(db_error)?;
    if updated {
        Ok(StatusCode::NO_CONTENT.into_response())
    } else {
        Ok(vercel_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Installation not found",
        ))
    }
}

async fn pg_vercel_delete_installation(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    state
        .store
        .delete_vercel_installation(&installation_id)
        .await
        .map_err(db_error)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "finalized": true })),
    )
        .into_response())
}

async fn pg_vercel_installation_plans(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath(_installation_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "plans": [
                { "id": "free", "scope": "installation", "name": "Free" },
                { "id": "growth", "scope": "installation", "name": "Growth" }
            ]
        })),
    )
        .into_response())
}

async fn pg_vercel_product_plans(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath(_product_slug): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "plans": [
                { "id": "free", "scope": "resource", "name": "Free" },
                { "id": "scale", "scope": "resource", "name": "Scale" }
            ]
        })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgVercelCreateResourceBody {
    product_id: String,
    name: String,
    billing_plan_id: String,
}

async fn pg_vercel_create_resource(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath(installation_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<PgVercelCreateResourceBody>,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    let idem_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(res) = state
        .store
        .create_vercel_resource(
            &installation_id,
            idem_key,
            body.product_id,
            body.name,
            body.billing_plan_id,
        )
        .await
        .map_err(db_error)?
    else {
        return Ok(vercel_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Installation not found",
        ));
    };
    Ok((StatusCode::OK, Json(res)).into_response())
}

async fn pg_vercel_get_resource(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath((installation_id, resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    let Some(res) = state
        .store
        .get_vercel_resource(&installation_id, &resource_id)
        .await
        .map_err(db_error)?
    else {
        return Ok(vercel_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Resource not found",
        ));
    };
    Ok((StatusCode::OK, Json(res)).into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PgVercelPatchResourceBody {
    name: Option<String>,
    billing_plan_id: Option<String>,
}

async fn pg_vercel_patch_resource(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath((installation_id, resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<PgVercelPatchResourceBody>,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    let Some(res) = state
        .store
        .patch_vercel_resource(
            &installation_id,
            &resource_id,
            body.name,
            body.billing_plan_id,
        )
        .await
        .map_err(db_error)?
    else {
        return Ok(vercel_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Resource not found",
        ));
    };
    Ok((StatusCode::OK, Json(res)).into_response())
}

async fn pg_vercel_delete_resource(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath((installation_id, resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    state
        .store
        .delete_vercel_resource(&installation_id, &resource_id)
        .await
        .map_err(db_error)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn pg_vercel_resource_plans(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath((_installation_id, _resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "plans": [
                { "id": "free", "scope": "resource", "name": "Free" },
                { "id": "scale", "scope": "resource", "name": "Scale" }
            ]
        })),
    )
        .into_response())
}

async fn pg_vercel_rotate_secrets(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    AxumPath((installation_id, resource_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    pg_authorize_vercel(&state, &headers)?;
    let Some(res) = state
        .store
        .rotate_vercel_resource_secret(&installation_id, &resource_id)
        .await
        .map_err(db_error)?
    else {
        return Ok(vercel_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "Resource not found",
        ));
    };
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "resourceId": res.id,
            "secretVersion": res.secret_version
        })),
    )
        .into_response())
}

async fn pg_vercel_webhook_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled || !state.vercel_configured {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let sig = headers
        .get("x-vercel-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !verify_vercel_webhook_signature(&raw_body, sig, &state.vercel_webhook_secret) {
        return Ok(vercel_error(
            StatusCode::UNAUTHORIZED,
            "invalid_signature",
            "Invalid Vercel webhook signature",
        ));
    }
    let Some(event) = parse_vercel_webhook_event(&raw_body) else {
        return Ok(vercel_error(
            StatusCode::BAD_REQUEST,
            "invalid_payload",
            "Invalid Vercel webhook payload",
        ));
    };
    if !event.id.is_empty() && !state.record_event_once("vercel", &event.id) {
        return Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "received": true, "replayed": true })),
        )
            .into_response());
    }
    if let Some(inst_id) = vercel_event_installation_id(&event.payload) {
        match event.event_type.as_str() {
            "marketplace.invoice.overdue" => {
                state
                    .store
                    .transition_vercel_installation_subscriptions(
                        &inst_id,
                        Some("active"),
                        "suspended",
                        "invoice-overdue",
                    )
                    .await
                    .map_err(db_error)?;
            }
            "marketplace.invoice.paid" => {
                state
                    .store
                    .transition_vercel_installation_subscriptions(
                        &inst_id,
                        Some("suspended"),
                        "active",
                        "invoice-paid",
                    )
                    .await
                    .map_err(db_error)?;
            }
            "integration-configuration.removed" => {
                state
                    .store
                    .delete_vercel_installation(&inst_id)
                    .await
                    .map_err(db_error)?;
                state
                    .store
                    .transition_vercel_installation_subscriptions(
                        &inst_id,
                        None,
                        "cancelled",
                        "integration-configuration.removed",
                    )
                    .await
                    .map_err(db_error)?;
            }
            "marketplace.member.changed"
                if event.payload.get("role").and_then(Value::as_str) == Some("NONE") =>
            {
                if let Some(email) = event.payload.get("userEmail").and_then(Value::as_str) {
                    state
                        .store
                        .remove_vercel_installation_member(&inst_id, email)
                        .await
                        .map_err(db_error)?;
                }
            }
            _ => {}
        }
    }
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response())
}

#[derive(Deserialize)]
struct PgVercelSsoQuery {
    mode: Option<String>,
    code: Option<String>,
    state: Option<String>,
}

async fn pg_vercel_sso_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Query(q): Query<PgVercelSsoQuery>,
) -> Response {
    if !state.is_billing_enabled || !state.vercel_configured {
        return StatusCode::NOT_FOUND.into_response();
    }
    if q.mode.as_deref() != Some("sso")
        || q.code.as_deref().is_none_or(|c| c.trim().is_empty())
        || q.state.as_deref().is_none_or(|s| s.trim().is_empty())
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        format!(
            "<html><body><h1>{VERCEL_SIGN_IN_EXPIRED}</h1><p>{VERCEL_SIGN_IN_UNCHECKED}</p></body></html>"
        ),
    )
        .into_response()
}
