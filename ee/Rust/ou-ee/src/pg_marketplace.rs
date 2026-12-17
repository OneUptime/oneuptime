//! PostgreSQL-backed Cloud & Self-Hosted Marketplace store (`GlobalConfig`,
//! `MarketplaceSubscription`, `MarketplaceUsageReport`, `MarketplaceCharge`,
//! `VercelMarketplaceInstallation`) and HTTP routers (`#13706`).

use crate::caller::{sent, thrown, with_callers, Caller, EeAuth};
use crate::marketplace::{
    can_file_usage_for_hour, claim_key, constant_time_secret_eq, is_azure_webhook_call,
    is_foreign_page_request, marketplace_usage_hour, posted_token, redirect_with_claim_cookie,
    refused_arrival, vercel_error, verify_vercel_webhook_signature, CloudMarketplaceKind,
    MarketplaceAdapter, MarketplacePurchaseResolver, MarketplaceTokenRefusal,
    PendingMarketplaceClaim, SelfHostedUsageState, SelfHostedUsageStore, StoredSelfHostedBilling,
    VercelInstallationRecord, VercelResourceRecord, AWS_EVENTS_SECRET_HEADER, CHOOSE_A_PROJECT,
    MARKETPLACE_CLAIM_COOKIE, MARKETPLACE_PURCHASE_TTL_HOURS, NOT_FROM_ONEUPTIME,
    NO_PURCHASE_WAITING, PLEASE_SIGN_IN, PROJECT_USAGE_READ_PERMISSIONS, USAGE_NOT_YOURS,
    VERCEL_SIGN_IN_EXPIRED, VERCEL_SIGN_IN_UNCHECKED,
};
use crate::marketplace_clients::{
    confirm_azure_webhook_operation, parse_aws_marketplace_event, parse_gcp_pubsub_event,
    parse_vercel_webhook_event, vercel_event_installation_id, HttpMarketplacePurchaseResolver,
    OidcJwtVerifier, AZURE_MARKETPLACE_API_RESOURCE_ID, AZURE_SAAS_API_BASE_URL,
    GOOGLE_OIDC_ISSUERS, GOOGLE_OIDC_JWKS_URL, VERCEL_MARKETPLACE_ISSUER,
    VERCEL_MARKETPLACE_JWKS_URL,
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
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_config::EnvSource;
use parking_lot::RwLock;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();
const MAX_NEW_PROJECT_NAME_LENGTH: usize = 100;
const MAX_PROCESSED_EVENT_IDS: usize = 10_000;

/// Canonical `MarketplaceSubscriptionStatus` values stored in PostgreSQL
/// (`Common/Types/Marketplace/MarketplaceSubscriptionStatus.ts`).
pub const MP_STATUS_PENDING: &str = "Pending";
/// Canonical active status.
pub const MP_STATUS_ACTIVE: &str = "Active";
/// Canonical suspended status.
pub const MP_STATUS_SUSPENDED: &str = "Suspended";
/// Canonical cancelled status.
pub const MP_STATUS_CANCELLED: &str = "Cancelled";

/// Normalizes a marketplace subscription status (either Node PascalCase or legacy lowercase)
/// into Node's canonical database value (`Pending`, `Active`, `Suspended`, `Cancelled`).
pub fn normalize_marketplace_status(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "active" => MP_STATUS_ACTIVE,
        "suspended" => MP_STATUS_SUSPENDED,
        "cancelled" | "canceled" => MP_STATUS_CANCELLED,
        _ => MP_STATUS_PENDING,
    }
}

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

impl From<sqlx::Error> for CompleteClaimError {
    fn from(err: sqlx::Error) -> Self {
        Self::Storage(err.to_string())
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
    match status.trim().to_ascii_lowercase().as_str() {
        "cancelled" | "canceled" => "canceled",
        "suspended" => "unpaid",
        "pending" => "incomplete",
        _ => "active",
    }
}

fn mp_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

/// Maps [`CloudMarketplaceKind`] to Node's exact database string stored in
/// `MarketplaceSubscription.marketplace` and `Project.billingMarketplace`
/// (`Common/Types/Marketplace/CloudMarketplace.ts`: `AWS`, `Azure`, `GoogleCloud`, `Vercel`).
pub fn marketplace_kind_str(kind: CloudMarketplaceKind) -> &'static str {
    kind.as_db_str()
}

/// Returns the legacy lowercase spelling previously written by early Rust builds so SQL
/// `WHERE` clauses seamlessly match and repair both Node rows and cut-over rows.
fn legacy_marketplace_kind_str(kind: CloudMarketplaceKind) -> &'static str {
    match kind {
        CloudMarketplaceKind::Aws => "aws",
        CloudMarketplaceKind::Azure => "azure",
        CloudMarketplaceKind::GoogleCloud => "google-cloud",
        CloudMarketplaceKind::Vercel => "vercel",
    }
}

/// Parses a database marketplace string (canonical or legacy) into [`CloudMarketplaceKind`].
pub fn parse_marketplace_kind(raw: &str) -> Option<CloudMarketplaceKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "aws" => Some(CloudMarketplaceKind::Aws),
        "azure" | "microsoft" => Some(CloudMarketplaceKind::Azure),
        "googlecloud" | "google-cloud" | "gcp" => Some(CloudMarketplaceKind::GoogleCloud),
        "vercel" => Some(CloudMarketplaceKind::Vercel),
        _ => None,
    }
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
        let mp_legacy = legacy_marketplace_kind_str(marketplace);

        let updated = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "marketplace" = $1,
                   "claimTokenHash" = $4,
                   "claimTokenExpiresAt" = $5,
                   "updatedAt" = NOW()
               WHERE "marketplace" IN ($1, $2)
                 AND "externalSubscriptionId" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(mp)
        .bind(mp_legacy)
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
                   VALUES (1, $1, $2, 'Pending', $3, $4)"#,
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
                completed: project_id.is_some() || status.eq_ignore_ascii_case(MP_STATUS_ACTIVE),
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
        let mut tx = self.pool.begin().await?;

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
                .await?;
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
                           "_id", "version", "name", "slug", "createdByUserId",
                           "billingMarketplace", "paymentProviderPlanId",
                           "paymentProviderSubscriptionStatus",
                           "paymentProviderMeteredSubscriptionStatus",
                           "welcomeChecklistState"
                       )
                       VALUES ($1, 1, $2, $3, $4, $5, $6, 'active', 'active', '{"startedWithOutcomes": true}'::jsonb)"#,
                )
                .bind(new_pid)
                .bind(trimmed)
                .bind(&slug)
                .bind(user_id)
                .bind(mp)
                .bind(plan_id.as_deref())
                .execute(&mut *tx)
                .await?;

                seed_marketplace_project_defaults(&mut tx, new_pid, Some(user_id)).await?;

                Some(new_pid)
            }
        };

        let updated = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "marketplace" = $4,
                   "status" = 'Active',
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
        .bind(mp)
        .execute(&mut *tx)
        .await?;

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
            .await?;
        }

        tx.commit().await?;
        if let Some(pid) = resolved_project_id {
            let _ = seed_default_notification_settings_for_user(&self.pool, pid, user_id).await;
        }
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
    /// Matches both canonical (`AWS`/`Azure`/`GoogleCloud`/`Vercel`) and legacy lowercase rows
    /// and repairs the stored spelling to Node's canonical values.
    pub async fn update_subscription_lifecycle(
        &self,
        update: SubscriptionLifecycleUpdate<'_>,
    ) -> Result<u64, String> {
        let mp = marketplace_kind_str(update.marketplace);
        let mp_legacy = legacy_marketplace_kind_str(update.marketplace);
        let status = normalize_marketplace_status(update.status);
        let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"UPDATE "MarketplaceSubscription"
               SET "marketplace" = $1,
                   "status" = $4,
                   "externalState" = COALESCE($5, "externalState"),
                   "externalPlanId" = COALESCE($6, "externalPlanId"),
                   "quantity" = COALESCE($7, "quantity"),
                   "externalEntitlementId" = COALESCE($8, "externalEntitlementId"),
                   "lastSyncedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "marketplace" IN ($1, $2)
                 AND ("externalSubscriptionId" = $3 OR "externalEntitlementId" = $3)
                 AND "deletedAt" IS NULL
               RETURNING "_id", "projectId""#,
        )
        .bind(mp)
        .bind(mp_legacy)
        .bind(update.external_id)
        .bind(status)
        .bind(update.external_state)
        .bind(update.plan_id)
        .bind(update.quantity)
        .bind(update.entitlement_id)
        .fetch_all(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let proj_status = project_subscription_status_for_marketplace(status);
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
        let to_norm = normalize_marketplace_status(to_status);
        let from_norm = from_status.map(normalize_marketplace_status);
        let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"UPDATE "MarketplaceSubscription"
               SET "marketplace" = 'Vercel',
                   "status" = $3,
                   "externalState" = $4,
                   "lastSyncedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "marketplace" IN ('Vercel', 'vercel')
                 AND "deletedAt" IS NULL
                 AND ($2::text IS NULL OR LOWER("status") = LOWER($2))
                 AND (
                     "externalCustomerId" = $1
                     OR "externalSubscriptionId" = $1
                     OR "externalSubscriptionId" LIKE ($1 || ':%')
                     OR "details" ->> 'installationId' = $1
                 )
               RETURNING "_id", "projectId""#,
        )
        .bind(installation_id)
        .bind(from_norm)
        .bind(to_norm)
        .bind(external_state)
        .fetch_all(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let proj_status = project_subscription_status_for_marketplace(to_norm);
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
                     WHERE "marketplace" IN ('Vercel', 'vercel')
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

    /// Worker job: `Marketplace:SyncPurchases` — queries the upstream marketplace adapter for
    /// every live purchase (`Active`/`Pending`) and updates status + `lastSyncedAt` ONLY after
    /// the upstream marketplace answered. Never stamps `lastSyncedAt` without an upstream check.
    pub async fn sync_purchases(&self) -> Result<u64, String> {
        self.sync_purchases_with_adapter(None).await
    }

    /// Same as [`Self::sync_purchases`] with an optional upstream [`MarketplaceAdapter`].
    pub async fn sync_purchases_with_adapter(
        &self,
        adapter: Option<&dyn MarketplaceAdapter>,
    ) -> Result<u64, String> {
        let rows: Vec<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "_id", "marketplace", "externalSubscriptionId", "projectId"
               FROM "MarketplaceSubscription"
               WHERE "deletedAt" IS NULL
                 AND LOWER("status") IN ('active', 'pending')"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(mp_err_str)?;

        if rows.is_empty() {
            return Ok(0);
        }

        let Some(adapter) = adapter.filter(|a| a.is_configured()) else {
            return Err(
                "Cloud marketplace purchase sync adapter is not configured; leaving subscriptions unsynced."
                    .to_string(),
            );
        };

        let mut synced = 0u64;
        for (sub_id, raw_mp, external_id, project_id) in rows {
            let Some(kind) = parse_marketplace_kind(&raw_mp) else {
                continue;
            };
            if adapter.marketplace() != kind {
                continue;
            }
            let upstream = adapter
                .sync_status(&external_id)
                .await
                .map_err(mp_err_str)?;
            let status = normalize_marketplace_status(&upstream.status);
            let mp = marketplace_kind_str(kind);
            sqlx::query(
                r#"UPDATE "MarketplaceSubscription"
                   SET "marketplace" = $2,
                       "status" = $3,
                       "externalPlanId" = COALESCE($4, "externalPlanId"),
                       "lastSyncedAt" = NOW(),
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(sub_id)
            .bind(mp)
            .bind(status)
            .bind(upstream.plan_id.as_deref())
            .execute(&self.pool)
            .await
            .map_err(mp_err_str)?;
            if let Some(pid) = project_id {
                let proj_status = project_subscription_status_for_marketplace(status);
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
            synced += 1;
        }
        Ok(synced)
    }

    /// Worker job: `Marketplace:ReportUsage` — creates `Pending` usage reports and ONLY marks
    /// them `Reported` (and advances `usageReportedUntil` / clears `unreportedUsageInUSD`) after
    /// the upstream marketplace adapter accepts the usage report.
    pub async fn report_cloud_usage(&self, now: DateTime<Utc>) -> Result<u64, String> {
        self.report_cloud_usage_with_adapter(now, None).await
    }

    /// Same as [`Self::report_cloud_usage`] with an optional upstream [`MarketplaceAdapter`].
    pub async fn report_cloud_usage_with_adapter(
        &self,
        now: DateTime<Utc>,
        adapter: Option<&dyn MarketplaceAdapter>,
    ) -> Result<u64, String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "marketplace", "externalSubscriptionId",
                      "usageReportedUntil", COALESCE("unreportedUsageInUSD"::float8, 0.0) AS "unreported"
               FROM "MarketplaceSubscription"
               WHERE "deletedAt" IS NULL
                 AND LOWER("status") = 'active'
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
        let mut unconfigured_count = 0u64;

        for row in rows {
            let sub_id: Uuid = row.get("_id");
            let project_id: Uuid = row.get("projectId");
            let raw_mp: String = row.get("marketplace");
            let external_id: String = row.get("externalSubscriptionId");
            let Some(kind) = parse_marketplace_kind(&raw_mp) else {
                continue;
            };
            let last_hour: Option<DateTime<Utc>> = row.get("usageReportedUntil");
            if !can_file_usage_for_hour(kind, last_hour, target_hour) {
                continue;
            }
            let unreported: f64 = row.get("unreported");
            let quantity = (unreported.ceil() as u64).max(1);
            let mp = marketplace_kind_str(kind);

            // Always persist Pending FIRST so usage stays billable if delivery fails.
            let report_row = sqlx::query(
                r#"INSERT INTO "MarketplaceUsageReport" (
                       "version", "marketplaceSubscriptionId", "projectId", "marketplace",
                       "periodStart", "periodEnd", "quantity", "status", "attempts"
                   )
                   VALUES (1, $1, $2, $3, $4, $5, $6, 'Pending', 1)
                   RETURNING "_id""#,
            )
            .bind(sub_id)
            .bind(project_id)
            .bind(mp)
            .bind(period_start)
            .bind(target_hour)
            .bind(i32::try_from(quantity).unwrap_or(i32::MAX))
            .fetch_one(&self.pool)
            .await
            .map_err(mp_err_str)?;
            let report_id: Uuid = report_row.get("_id");

            let Some(ad) = adapter.filter(|a| a.marketplace() == kind && a.is_configured()) else {
                unconfigured_count += 1;
                continue;
            };

            let ext_report_id = ad
                .report_usage(&external_id, "usage", quantity, target_hour)
                .await
                .map_err(mp_err_str)?;

            sqlx::query(
                r#"UPDATE "MarketplaceUsageReport"
                   SET "status" = 'Reported',
                       "reportedAt" = NOW(),
                       "externalReportId" = $2,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(report_id)
            .bind(&ext_report_id)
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
        if unconfigured_count > 0 {
            return Err(format!(
                "Cloud marketplace usage adapter is not configured for {unconfigured_count} subscription(s); reports kept Pending and usage remains billable."
            ));
        }
        Ok(filed)
    }

    /// Worker job: `Marketplace:VercelBilling` — never marks installations billed/invoiced
    /// without actually sending billing data to Vercel. Returns `Ok(0)` when no active
    /// installations exist, or `Err` when active installations exist without a configured
    /// Vercel billing transport so periods remain billable.
    pub async fn bill_vercel_installations(&self) -> Result<u64, String> {
        let active_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "VercelMarketplaceInstallation"
               WHERE "deletedAt" IS NULL AND LOWER("status") = 'active'"#,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(mp_err_str)?;
        if active_count == 0 {
            return Ok(0);
        }
        Err(format!(
            "Vercel marketplace billing transport is not configured for {active_count} active installation(s); billingDataSentAt and invoicedUntil left unchanged."
        ))
    }

    /// Unlinks a deleted project's marketplace subscription so the purchase is closed/unlinked
    /// cleanly (`#14480` Finding 5, Node `EnterpriseServerModule.afterProjectsDelete`).
    pub async fn unlink_project_subscription(&self, project_id: Uuid) -> Result<u64, String> {
        let res = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "projectId" = NULL,
                   "status" = 'Cancelled',
                   "externalState" = 'project-deleted',
                   "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(res.rows_affected())
    }

    /// Syncs a project's plan change onto its linked marketplace subscription (`#14480` Finding 5).
    pub async fn update_project_plan_on_marketplace(
        &self,
        project_id: Uuid,
        new_plan_id: &str,
    ) -> Result<u64, String> {
        let res = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "externalPlanId" = $2,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(new_plan_id)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(res.rows_affected())
    }

    // ------------------------------------------------------------------------
    // Vercel Provider API v1 persistence over `VercelMarketplaceInstallation`
    // + `MarketplaceSubscription` (NEVER clobbering `acceptedPolicies`)
    // ------------------------------------------------------------------------

    async fn find_vercel_installation_row(
        &self,
        installation_id: &str,
    ) -> Result<Option<(Uuid, Option<String>)>, String> {
        let row = sqlx::query(
            r#"SELECT "_id", "tokenType"
               FROM "VercelMarketplaceInstallation"
               WHERE "installationId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(installation_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(row.map(|r| (r.get("_id"), r.get("tokenType"))))
    }

    async fn list_vercel_resources(
        &self,
        installation_id: &str,
    ) -> Result<BTreeMap<String, VercelResourceRecord>, String> {
        let rows = sqlx::query(
            r#"SELECT "details", "externalPlanId"
               FROM "MarketplaceSubscription"
               WHERE "marketplace" IN ('Vercel', 'vercel')
                 AND "externalCustomerId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(installation_id)
        .fetch_all(&self.pool)
        .await
        .map_err(mp_err_str)?;

        let mut resources = BTreeMap::new();
        for row in rows {
            let details: Option<Value> = row.get("details");
            if let Some(res) = details
                .and_then(|v| v.get("resource").cloned())
                .and_then(|v| serde_json::from_value::<VercelResourceRecord>(v).ok())
            {
                resources.insert(res.id.clone(), res);
            }
        }
        Ok(resources)
    }

    /// Upserts a Vercel installation record without clobbering `"acceptedPolicies"`.
    pub async fn upsert_vercel_installation(
        &self,
        installation_id: &str,
        billing_plan_id: Option<&str>,
    ) -> Result<(), String> {
        if let Some((row_id, _)) = self.find_vercel_installation_row(installation_id).await? {
            if let Some(plan) = billing_plan_id {
                sqlx::query(
                    r#"UPDATE "VercelMarketplaceInstallation"
                       SET "tokenType" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(row_id)
                .bind(plan)
                .execute(&self.pool)
                .await
                .map_err(mp_err_str)?;
            }
            return Ok(());
        }
        let plan = billing_plan_id.unwrap_or("free");
        sqlx::query(
            r#"INSERT INTO "VercelMarketplaceInstallation" (
                   "version", "installationId", "tokenType", "status"
               )
               VALUES (1, $1, $2, 'Active')"#,
        )
        .bind(installation_id)
        .bind(plan)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }

    /// Fetches a Vercel installation record and its resources from `MarketplaceSubscription`.
    pub async fn get_vercel_installation(
        &self,
        installation_id: &str,
    ) -> Result<Option<VercelInstallationRecord>, String> {
        let Some((_, plan)) = self.find_vercel_installation_row(installation_id).await? else {
            return Ok(None);
        };
        let resources = self.list_vercel_resources(installation_id).await?;
        Ok(Some(VercelInstallationRecord {
            installation_id: installation_id.to_string(),
            billing_plan_id: plan.unwrap_or_else(|| "free".to_string()),
            resources,
        }))
    }

    /// Updates an existing Vercel installation's billing plan.
    pub async fn patch_vercel_installation(
        &self,
        installation_id: &str,
        billing_plan_id: Option<&str>,
    ) -> Result<bool, String> {
        let Some((row_id, _)) = self.find_vercel_installation_row(installation_id).await? else {
            return Ok(false);
        };
        if let Some(plan) = billing_plan_id {
            sqlx::query(
                r#"UPDATE "VercelMarketplaceInstallation"
                   SET "tokenType" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(row_id)
            .bind(plan)
            .execute(&self.pool)
            .await
            .map_err(mp_err_str)?;
        }
        Ok(true)
    }

    /// Soft-deletes a Vercel installation.
    pub async fn delete_vercel_installation(&self, installation_id: &str) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "VercelMarketplaceInstallation"
               SET "status" = 'Cancelled',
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

    /// Provisions a Vercel resource under `installation_id` (creating a real `Project` and
    /// `MarketplaceSubscription` row with optional idempotency key; never writes `acceptedPolicies`).
    pub async fn create_vercel_resource(
        &self,
        installation_id: &str,
        idempotency_key: Option<&str>,
        product_id: String,
        name: String,
        billing_plan_id: String,
    ) -> Result<Option<VercelResourceRecord>, String> {
        if self
            .find_vercel_installation_row(installation_id)
            .await?
            .is_none()
        {
            return Ok(None);
        }
        if let Some(key) = idempotency_key {
            let existing: Option<Option<Value>> = sqlx::query_scalar(
                r#"SELECT "details"
                   FROM "MarketplaceSubscription"
                   WHERE "marketplace" IN ('Vercel', 'vercel')
                     AND "externalCustomerId" = $1
                     AND "details" ->> 'idempotencyKey' = $2
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(installation_id)
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(mp_err_str)?;
            if let Some(res) = existing
                .flatten()
                .and_then(|v| v.get("resource").cloned())
                .and_then(|v| serde_json::from_value::<VercelResourceRecord>(v).ok())
            {
                return Ok(Some(res));
            }
        }

        let resource = VercelResourceRecord {
            id: format!("res_{}", Uuid::new_v4()),
            product_id,
            name: name.clone(),
            billing_plan_id: billing_plan_id.clone(),
            secret_version: 1,
        };
        let project_id = Uuid::new_v4();
        let slug = format!("vercel-{}", project_id.simple());
        let project_name = if name.trim().is_empty() {
            "Vercel Project"
        } else {
            name.trim()
        };
        let mut tx = self.pool.begin().await.map_err(mp_err_str)?;
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "version", "name", "slug",
                   "billingMarketplace", "paymentProviderPlanId",
                   "paymentProviderSubscriptionStatus",
                   "paymentProviderMeteredSubscriptionStatus",
                   "welcomeChecklistState"
               )
               VALUES ($1, 1, $2, $3, 'Vercel', $4, 'active', 'active', '{"startedWithOutcomes": true}'::jsonb)"#,
        )
        .bind(project_id)
        .bind(project_name)
        .bind(&slug)
        .bind(&billing_plan_id)
        .execute(&mut *tx)
        .await
        .map_err(mp_err_str)?;

        seed_marketplace_project_defaults(&mut tx, project_id, None)
            .await
            .map_err(mp_err_str)?;

        let details = serde_json::json!({
            "installationId": installation_id,
            "resourceId": resource.id,
            "idempotencyKey": idempotency_key,
            "resource": resource,
        });
        let ext_sub_id = format!("{installation_id}:{}", resource.id);
        sqlx::query(
            r#"INSERT INTO "MarketplaceSubscription" (
                   "version", "marketplace", "externalSubscriptionId",
                   "externalCustomerId", "externalPlanId", "status",
                   "projectId", "details"
               )
               VALUES (1, 'Vercel', $1, $2, $3, 'Active', $4, $5)"#,
        )
        .bind(&ext_sub_id)
        .bind(installation_id)
        .bind(&billing_plan_id)
        .bind(project_id)
        .bind(details)
        .execute(&mut *tx)
        .await
        .map_err(mp_err_str)?;

        tx.commit().await.map_err(mp_err_str)?;

        Ok(Some(resource))
    }

    /// Fetches one provisioned Vercel resource.
    pub async fn get_vercel_resource(
        &self,
        installation_id: &str,
        resource_id: &str,
    ) -> Result<Option<VercelResourceRecord>, String> {
        let ext_sub_id = format!("{installation_id}:{resource_id}");
        let details: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "details"
               FROM "MarketplaceSubscription"
               WHERE "marketplace" IN ('Vercel', 'vercel')
                 AND "externalSubscriptionId" = $1
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&ext_sub_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(details
            .flatten()
            .and_then(|v| v.get("resource").cloned())
            .and_then(|v| serde_json::from_value::<VercelResourceRecord>(v).ok()))
    }

    /// Patches one provisioned Vercel resource.
    pub async fn patch_vercel_resource(
        &self,
        installation_id: &str,
        resource_id: &str,
        name: Option<String>,
        billing_plan_id: Option<String>,
    ) -> Result<Option<VercelResourceRecord>, String> {
        let ext_sub_id = format!("{installation_id}:{resource_id}");
        let row = sqlx::query(
            r#"SELECT "_id", "details"
               FROM "MarketplaceSubscription"
               WHERE "marketplace" IN ('Vercel', 'vercel')
                 AND "externalSubscriptionId" = $1
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&ext_sub_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let row_id: Uuid = row.get("_id");
        let mut details: Value = row.get::<Option<Value>, _>("details").unwrap_or_default();
        let Some(mut res) = details
            .get("resource")
            .cloned()
            .and_then(|v| serde_json::from_value::<VercelResourceRecord>(v).ok())
        else {
            return Ok(None);
        };
        if let Some(n) = name {
            res.name = n;
        }
        if let Some(p) = billing_plan_id {
            res.billing_plan_id = p;
        }
        details["resource"] = serde_json::to_value(&res).map_err(mp_err_str)?;
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "externalPlanId" = $2, "details" = $3, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(row_id)
        .bind(&res.billing_plan_id)
        .bind(details)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(Some(res))
    }

    /// Deletes one provisioned Vercel resource.
    pub async fn delete_vercel_resource(
        &self,
        installation_id: &str,
        resource_id: &str,
    ) -> Result<(), String> {
        let ext_sub_id = format!("{installation_id}:{resource_id}");
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "status" = 'Cancelled', "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "marketplace" IN ('Vercel', 'vercel')
                 AND "externalSubscriptionId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(&ext_sub_id)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }

    /// Rotates secrets for one provisioned Vercel resource.
    pub async fn rotate_vercel_resource_secret(
        &self,
        installation_id: &str,
        resource_id: &str,
    ) -> Result<Option<VercelResourceRecord>, String> {
        let ext_sub_id = format!("{installation_id}:{resource_id}");
        let row = sqlx::query(
            r#"SELECT "_id", "details"
               FROM "MarketplaceSubscription"
               WHERE "marketplace" IN ('Vercel', 'vercel')
                 AND "externalSubscriptionId" = $1
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&ext_sub_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let row_id: Uuid = row.get("_id");
        let mut details: Value = row.get::<Option<Value>, _>("details").unwrap_or_default();
        let Some(mut res) = details
            .get("resource")
            .cloned()
            .and_then(|v| serde_json::from_value::<VercelResourceRecord>(v).ok())
        else {
            return Ok(None);
        };
        res.secret_version = res.secret_version.saturating_add(1);
        details["resource"] = serde_json::to_value(&res).map_err(mp_err_str)?;
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "details" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(row_id)
        .bind(details)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(Some(res))
    }
}

/// `GlobalConfig.enterpriseMarketplaceBilling` (`MarketplaceBillingStore`): read and
/// written as root, the license column it is.
#[async_trait]
impl SelfHostedUsageStore for PgMarketplaceStore {
    async fn load(&self) -> Result<Option<StoredSelfHostedBilling>, String> {
        let row: Option<(Option<Uuid>, Option<Value>)> = sqlx::query_as(
            r#"SELECT "instanceId", "enterpriseMarketplaceBilling"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        let Some((instance_id, billing)) = row else {
            return Ok(None);
        };
        // What was bought is never written over by a state that could not be read (#14478).
        let state = SelfHostedUsageState::from_json(&billing.unwrap_or(Value::Null))?;
        Ok(Some(StoredSelfHostedBilling {
            state,
            instance_id: instance_id.map(|id| id.to_string()),
        }))
    }

    async fn save(&self, state: &SelfHostedUsageState) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "enterpriseMarketplaceBilling" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(state.to_json())
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }

    async fn count_users(&self) -> Result<u64, String> {
        let count: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "User" WHERE "deletedAt" IS NULL"#)
                .fetch_one(&self.pool)
                .await
                .map_err(mp_err_str)?;
        Ok(u64::try_from(count).unwrap_or(0))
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
    /// Azure AD client secret for confirming SaaS Fulfillment webhook operations (`AZURE_MARKETPLACE_CLIENT_SECRET`).
    pub azure_client_secret: Option<String>,
    /// Optional override for Azure OAuth2 token URL (`AZURE_MARKETPLACE_TOKEN_URL`).
    pub azure_token_url: Option<String>,
    /// Azure SaaS Fulfillment API base URL (`AZURE_MARKETPLACE_API_BASE_URL`).
    pub azure_api_base_url: String,
    /// Optional override for Azure AD JWKS URL (`AZURE_MARKETPLACE_JWKS_URL`).
    pub azure_jwks_url: Option<String>,
    /// Optional static bearer fallback when GCP Pub/Sub OIDC env vars are unset.
    pub gcp_events_bearer: String,
    /// Expected OIDC audience for GCP Pub/Sub push JWTs (`GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE`,
    /// or Node's `GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE`; with a service account and
    /// neither, the push endpoint's own URL).
    pub gcp_push_audience: Option<String>,
    /// Expected service-account email for GCP Pub/Sub push JWTs (`GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT`,
    /// or Node's `GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL`).
    pub gcp_push_service_account: Option<String>,
    /// JWKS URL for GCP OIDC verification (`GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL`).
    pub gcp_oidc_jwks_url: String,
    /// Optional Google Cloud Marketplace provider ID (`GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID`).
    pub gcp_provider_id: Option<String>,
    /// Whether Vercel integration is configured (`404` when false).
    pub vercel_configured: bool,
    /// Vercel Marketplace OIDC client ID (`VERCEL_MARKETPLACE_CLIENT_ID`, JWT `aud`).
    pub vercel_client_id: Option<String>,
    /// Vercel Marketplace JWKS URL (`VERCEL_MARKETPLACE_JWKS_URL`).
    pub vercel_jwks_url: String,
    /// Optional static Vercel bearer token fallback (tests).
    pub vercel_oidc_token: String,
    /// Vercel webhook HMAC secret.
    pub vercel_webhook_secret: String,
    /// Shared RS256 OIDC JWKS verifier.
    pub oidc_verifier: Arc<OidcJwtVerifier>,
    /// Outbound HTTP client for webhook operation confirmations.
    pub http_client: Client,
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
        let vercel_client_id = env.get_non_empty("VERCEL_MARKETPLACE_CLIENT_ID");
        let vercel_jwks_url = VERCEL_MARKETPLACE_JWKS_URL.to_string();
        let vercel_configured = vercel_client_id.is_some()
            || !vercel_oidc_token.is_empty()
            || !vercel_webhook_secret.is_empty();
        // Read under the Node.js server's names too, which installs set
        // (#14400): GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL and
        // GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE.
        let gcp_push_service_account = env
            .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUSH_SERVICE_ACCOUNT")
            .or_else(|| env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL"));
        // Pub/Sub signs each push for the push endpoint's own URL unless its
        // subscription names another audience: Node's default.
        let gcp_push_audience = env
            .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUSH_AUDIENCE")
            .or_else(|| env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PUBSUB_AUDIENCE"))
            .or_else(|| {
                gcp_push_service_account
                    .as_ref()
                    .map(|_| format!("{public_origin}/api/marketplace/google-cloud/events"))
            });
        let oidc_verifier = Arc::new(OidcJwtVerifier::new());
        let purchase_resolver = Arc::new(HttpMarketplacePurchaseResolver::from_env(
            env,
            Arc::clone(&oidc_verifier),
        ));
        let http_client = Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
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
            azure_client_secret: env.get_non_empty("AZURE_MARKETPLACE_CLIENT_SECRET"),
            azure_token_url: None,
            azure_api_base_url: AZURE_SAAS_API_BASE_URL.to_string(),
            azure_jwks_url: env.get_non_empty("AZURE_MARKETPLACE_JWKS_URL"),
            gcp_events_bearer: env
                .get_non_empty("GCP_MARKETPLACE_EVENTS_BEARER")
                .unwrap_or_default(),
            gcp_push_audience,
            gcp_push_service_account,
            gcp_oidc_jwks_url: env
                .get_non_empty("GOOGLE_CLOUD_MARKETPLACE_OIDC_JWKS_URL")
                .unwrap_or_else(|| GOOGLE_OIDC_JWKS_URL.to_string()),
            gcp_provider_id: env.get_non_empty("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID"),
            vercel_configured,
            vercel_client_id,
            vercel_jwks_url,
            vercel_oidc_token,
            vercel_webhook_secret,
            oidc_verifier,
            http_client,
            processed_events: RwLock::new(HashSet::new()),
            purchase_resolver,
        }
    }

    /// Returns `true` if `(provider, event_id)` was already processed after a successful write.
    fn is_event_processed(&self, provider: &str, event_id: &str) -> bool {
        self.processed_events
            .read()
            .contains(&format!("{provider}:{event_id}"))
    }

    /// Marks `(provider, event_id)` processed AFTER durable persistence succeeds, bounding the
    /// in-memory set so it never grows without limit.
    fn mark_event_processed(&self, provider: &str, event_id: &str) {
        let mut guard = self.processed_events.write();
        record_bounded_event(
            &mut guard,
            MAX_PROCESSED_EVENT_IDS,
            format!("{provider}:{event_id}"),
        );
    }
}

fn record_bounded_event(set: &mut HashSet<String>, max_entries: usize, key: String) {
    if set.len() >= max_entries {
        set.clear();
    }
    set.insert(key);
}

fn azure_oauth_token_url(override_url: Option<&str>, tenant_id: &str) -> String {
    override_url.map(str::to_string).unwrap_or_else(|| {
        format!("https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/token")
    })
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
        let event_id = json
            .get("eventId")
            .or_else(|| json.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if let Some(eid) = event_id {
            if state.is_event_processed("aws", eid) {
                return Ok((
                    StatusCode::OK,
                    Json(serde_json::json!({ "received": true, "replayed": true })),
                )
                    .into_response());
            }
        }
        if let Some(ev) = parse_aws_marketplace_event(&json) {
            state
                .store
                .update_subscription_lifecycle(SubscriptionLifecycleUpdate {
                    marketplace: CloudMarketplaceKind::Aws,
                    external_id: &ev.external_id,
                    status: ev.status,
                    external_state: Some(&ev.external_state),
                    plan_id: ev.offer_id.as_deref(),
                    quantity: None,
                    entitlement_id: ev.agreement_id.as_deref(),
                })
                .await
                .map_err(db_error)?;
        }
        if let Some(eid) = event_id {
            state.mark_event_processed("aws", eid);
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
    if !op_id.is_empty() && state.is_event_processed("azure", op_id) {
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
        "Unsubscribe" => MP_STATUS_CANCELLED,
        "Suspend" => MP_STATUS_SUSPENDED,
        _ => MP_STATUS_ACTIVE,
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
    if matches!(action, "ChangePlan" | "ChangeQuantity" | "Reinstate") && !op_id.is_empty() {
        if let (Some(tenant_id), Some(client_id), Some(client_secret)) = (
            state.azure_tenant_id.as_deref(),
            state.azure_client_id.as_deref(),
            state.azure_client_secret.as_deref(),
        ) {
            let token_url = azure_oauth_token_url(state.azure_token_url.as_deref(), tenant_id);
            if let Err(err) = confirm_azure_webhook_operation(
                &state.http_client,
                &token_url,
                &state.azure_api_base_url,
                client_id,
                client_secret,
                ext_id,
                op_id,
                plan_id,
                quantity,
            )
            .await
            {
                tracing::warn!(%err, subscription_id = ext_id, operation_id = op_id, "failed to confirm Azure webhook operation");
                return Err(db_error(err));
            }
        }
    }
    state.mark_event_processed("azure", op_id);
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
        if state.is_event_processed("gcp", event_id) {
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
            "ACCOUNT_DELETED" | "ENTITLEMENT_CANCELLED" | "ENTITLEMENT_DELETED" => {
                MP_STATUS_CANCELLED
            }
            _ => MP_STATUS_ACTIVE,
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
    if let Some(ref event_id) = event.event_id {
        state.mark_event_processed("gcp", event_id);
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

fn build_purchase_details_payload(
    claim: &PendingMarketplaceClaim,
    signed_in_email: &str,
    projects: Vec<Value>,
) -> Value {
    let status = if claim.completed {
        MP_STATUS_ACTIVE
    } else {
        MP_STATUS_PENDING
    };
    serde_json::json!({
        "marketplace": claim.marketplace.as_db_str(),
        "marketplaceName": claim.marketplace.display_name(),
        "status": status,
        "buyerId": claim.external_id,
        "buyerEmail": Value::Null,
        "marketplacePlan": Value::Null,
        "isFreeTrial": false,
        "linkedProjectId": Value::Null,
        "signedInEmail": signed_in_email,
        "projects": projects,
        "plans": [],
        "canCreateProject": !claim.completed,
        "externalId": claim.external_id,
        "completed": claim.completed,
        "expiresAt": claim.expires_at,
    })
}

async fn pg_purchase_details_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let (_, user_id, _, claim) = pg_claimed_purchase(&state, &headers, &caller).await?;
    let email: String = sqlx::query_scalar(
        r#"SELECT email FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(user_id)
    .fetch_optional(state.store.pool())
    .await
    .map_err(mp_err_str)
    .map_err(db_error)?
    .unwrap_or_default();
    let project_rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        r#"SELECT DISTINCT p."_id", p."name", p."billingMarketplace"
           FROM "Project" p
           JOIN "TeamMember" tm ON tm."projectId" = p."_id"
           WHERE tm."userId" = $1
             AND tm."hasAcceptedInvitation" = true
             AND tm."deletedAt" IS NULL
             AND p."deletedAt" IS NULL
           ORDER BY p."name" ASC"#,
    )
    .bind(user_id)
    .fetch_all(state.store.pool())
    .await
    .map_err(mp_err_str)
    .map_err(db_error)?;
    let projects: Vec<Value> = project_rows
        .into_iter()
        .map(|(pid, name, existing_mp)| {
            let eligible = existing_mp.is_none();
            let mut item = serde_json::json!({
                "id": pid.to_string(),
                "name": name,
                "isEligible": eligible,
            });
            if !eligible {
                item["refusal"] = serde_json::json!("already-marketplace");
            }
            item
        })
        .collect();
    Ok((
        StatusCode::OK,
        Json(build_purchase_details_payload(&claim, &email, projects)),
    )
        .into_response())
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

async fn pg_authorize_vercel(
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
    let token = bearer_token(headers);
    if !token.is_empty() && token.split('.').count() == 3 {
        if let Some(ref client_id) = state.vercel_client_id {
            let issuers = vec![VERCEL_MARKETPLACE_ISSUER.to_string()];
            let audiences = vec![client_id.clone()];
            if let Ok(claims) = state
                .oidc_verifier
                .verify_rs256(
                    token,
                    &state.vercel_jwks_url,
                    &issuers,
                    &audiences,
                    Utc::now(),
                )
                .await
            {
                let token_type = claims.get("type").and_then(Value::as_str);
                if token_type.is_none() || token_type == Some("access_token") {
                    return Ok(());
                }
            }
            return Err(vercel_error(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Invalid Vercel OIDC bearer token",
            ));
        }
    }
    if !constant_time_secret_eq(token, &state.vercel_oidc_token) {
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    pg_authorize_vercel(&state, &headers).await?;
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
    if !event.id.is_empty() && state.is_event_processed("vercel", &event.id) {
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
                        Some(MP_STATUS_ACTIVE),
                        MP_STATUS_SUSPENDED,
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
                        Some(MP_STATUS_SUSPENDED),
                        MP_STATUS_ACTIVE,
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
                        MP_STATUS_CANCELLED,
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
    if !event.id.is_empty() {
        state.mark_event_processed("vercel", &event.id);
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

/// Seeds all default project teams, permissions, creator membership, monitor/incident/alert/
/// maintenance/postmortem/security-case states, severities, priorities, and roles inside `tx`
/// matching Node's `ProjectService.onCreateSuccess` (`#14486` #1).
async fn seed_marketplace_project_defaults(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    owner_user_id: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    type DefaultTeamSeed<'a> = (&'a str, &'a str, &'a str, &'a str, bool, bool, bool, bool);
    let default_teams: [DefaultTeamSeed<'_>; 3] = [
        (
            "Owners",
            "owners",
            "This team is for Project Owners. Adding team members to this team will give them root level permissions.",
            "ProjectOwner",
            true,
            false,
            false,
            false,
        ),
        (
            "Admin",
            "admin",
            "This team is for Project Admins. Admins can invite members to any team and create project resources.",
            "ProjectAdmin",
            false,
            false,
            false,
            false,
        ),
        (
            "Members",
            "members",
            "This team is for project members. Members can interact with any project resources like monitors, incidents, etc.",
            "ProjectMember",
            false,
            true,
            true,
            true,
        ),
    ];
    for (name, slug_prefix, desc, perm, needs_one, perms_ed, team_del, team_ed) in default_teams {
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" (
                   "_id", "version", "projectId", "name", "slug", "description",
                   "shouldHaveAtLeastOneMember", "isPermissionsEditable",
                   "isTeamDeleteable", "isTeamEditable"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{slug_prefix}-{}", team_id.simple()))
        .bind(desc)
        .bind(needs_one)
        .bind(perms_ed)
        .bind(team_del)
        .bind(team_ed)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TeamPermission" (
                   "_id", "version", "teamId", "projectId", "permission", "isBlockPermission"
               )
               VALUES ($1, 1, $2, $3, $4, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(team_id)
        .bind(project_id)
        .bind(perm)
        .execute(&mut **tx)
        .await?;

        if name == "Owners" {
            if let Some(uid) = owner_user_id {
                sqlx::query(
                    r#"INSERT INTO "TeamMember" (
                           "_id", "version", "teamId", "projectId", "userId",
                           "hasAcceptedInvitation", "invitationAcceptedAt"
                       )
                       VALUES ($1, 1, $2, $3, $4, true, NOW())"#,
                )
                .bind(Uuid::new_v4())
                .bind(team_id)
                .bind(project_id)
                .bind(uid)
                .execute(&mut **tx)
                .await?;
            }
        }
    }

    for (name, desc, color, priority, is_op, is_off) in [
        (
            "Operational",
            "Monitor operating normally",
            "#2ab57d",
            1i32,
            true,
            false,
        ),
        (
            "Degraded",
            "Monitor is operating at reduced performance.",
            "#ffbf53",
            2i32,
            false,
            false,
        ),
        (
            "Offline",
            "Monitor is offline.",
            "#fd625e",
            3i32,
            false,
            true,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "version", "projectId", "name", "slug", "description",
                   "color", "priority", "isOperationalState", "isOfflineState"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(priority)
        .bind(is_op)
        .bind(is_off)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order, is_created, is_ack, is_resolved) in [
        (
            "Identified",
            "When an incident is created, it belongs to this state",
            "#fd625e",
            1i16,
            true,
            false,
            false,
        ),
        (
            "Acknowledged",
            "When an incident is acknowledged, it belongs to this state.",
            "#ffbf53",
            2i16,
            false,
            true,
            false,
        ),
        (
            "Resolved",
            "When an incident is resolved, it belongs to this state.",
            "#2ab57d",
            3i16,
            false,
            false,
            true,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState" (
                   "_id", "version", "projectId", "name", "slug", "description",
                   "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(is_created)
        .bind(is_ack)
        .bind(is_resolved)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertState" (
                   "_id", "version", "projectId", "name", "description",
                   "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(desc.replace("incident", "alert"))
        .bind(color)
        .bind(order)
        .bind(is_created)
        .bind(is_ack)
        .bind(is_resolved)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order) in [
        (
            "Critical Incident",
            "Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.",
            "#b70400",
            1i16,
        ),
        (
            "Major Incident",
            "Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing.",
            "#fd625e",
            2i16,
        ),
        (
            "Minor Incident",
            "Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance.",
            "#ffbf53",
            3i16,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("isev-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order) in [
        (
            "High",
            "Issues causing very high impact to customers. Immediate attention is required.",
            "#b70400",
            1i16,
        ),
        (
            "Low",
            "Issues causing low impact to customers.",
            "#ffbf53",
            2i16,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("asev-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order, is_sched, is_ongoing, is_ended, is_resolved) in [
        (
            "Scheduled",
            "When an event is scheduled, it belongs to this state",
            "#000000",
            1i16,
            true,
            false,
            false,
            false,
        ),
        (
            "Ongoing",
            "When an event is ongoing, it belongs to this state.",
            "#ffbf53",
            2i16,
            false,
            true,
            false,
            false,
        ),
        (
            "Ended",
            "Maintenance events switch to this state when they end.",
            "#4A4A4A",
            3i16,
            false,
            false,
            true,
            false,
        ),
        (
            "Completed",
            "When an event is completed, it belongs to this state.",
            "#2ab57d",
            4i16,
            false,
            false,
            false,
            true,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("sms-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(is_sched)
        .bind(is_ongoing)
        .bind(is_ended)
        .bind(is_resolved)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order, not_started, draft, completed) in [
        (
            "Not Started",
            "Nobody has written this postmortem yet.",
            "#6b7280",
            1i16,
            true,
            false,
            false,
        ),
        (
            "Draft",
            "The postmortem is being written.",
            "#ffbf53",
            2i16,
            false,
            true,
            false,
        ),
        (
            "Completed",
            "The postmortem is written and done.",
            "#2ab57d",
            3i16,
            false,
            false,
            true,
        ),
        (
            "Not Needed",
            "This incident does not need a postmortem.",
            "#c2c2c2",
            4i16,
            false,
            false,
            false,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentPostmortemStatus" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "isNotStartedStatus", "isDraftStatus", "isCompletedStatus"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("ips-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(not_started)
        .bind(draft)
        .bind(completed)
        .execute(&mut **tx)
        .await?;
    }

    let role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentRole" (
               "_id", "version", "projectId", "name", "slug", "description",
               "color", "roleIcon", "isPrimaryRole", "isDeleteable"
           )
           VALUES ($1, 1, $2, 'Incident Commander', $3, $4, '#a855f7', 'ShieldCheck', true, false)"#,
    )
    .bind(role_id)
    .bind(project_id)
    .bind(format!("ir-{}", role_id.simple()))
    .bind("Primary decision maker during an incident. Responsible for coordinating the response and making final decisions.")
    .execute(&mut **tx)
    .await?;

    for (name, desc, color, order, is_crit, is_high, is_med, is_low, is_info, ack_m, cont_m) in [
        (
            "Critical",
            "An active attack or a confirmed breach. Respond immediately.",
            "#fd625e",
            1i16,
            true,
            false,
            false,
            false,
            false,
            Some(15i32),
            Some(240i32),
        ),
        (
            "High",
            "Likely malicious. Look into it as soon as you can.",
            "#f1734f",
            2i16,
            false,
            true,
            false,
            false,
            false,
            Some(60i32),
            Some(1440i32),
        ),
        (
            "Medium",
            "Suspicious, or of unknown weight. Look into it today.",
            "#ffbf53",
            3i16,
            false,
            false,
            true,
            false,
            false,
            Some(720i32),
            Some(4320i32),
        ),
        (
            "Low",
            "Unlikely to be harmful, but worth a look.",
            "#3686be",
            4i16,
            false,
            false,
            false,
            true,
            false,
            Some(1440i32),
            Some(10080i32),
        ),
        (
            "Informational",
            "For the record. Nothing needs to be done.",
            "#6b7280",
            5i16,
            false,
            false,
            false,
            false,
            true,
            None,
            None,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCasePriority" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "isCriticalPriority", "isHighPriority", "isMediumPriority",
                   "isLowPriority", "isInformationalPriority",
                   "acknowledgeWithinInMinutes", "containWithinInMinutes"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("scp-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(is_crit)
        .bind(is_high)
        .bind(is_med)
        .bind(is_low)
        .bind(is_info)
        .bind(ack_m)
        .bind(cont_m)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order, is_new, is_ack, is_cont, is_closed) in [
        (
            "New",
            "Nobody has looked at it yet.",
            "#fd625e",
            1i16,
            true,
            false,
            false,
            false,
        ),
        (
            "Investigating",
            "Someone is working out what happened.",
            "#ffbf53",
            2i16,
            false,
            true,
            false,
            false,
        ),
        (
            "Contained",
            "The threat can no longer do harm; the cleanup is still to do.",
            "#3686be",
            3i16,
            false,
            false,
            true,
            false,
        ),
        (
            "Closed",
            "Done, with a verdict on what it was.",
            "#2ab57d",
            4i16,
            false,
            false,
            false,
            true,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStatus" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("scs-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(is_new)
        .bind(is_ack)
        .bind(is_cont)
        .bind(is_closed)
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_marketplace_spellings_and_purchase_details_contract() {
        assert_eq!(marketplace_kind_str(CloudMarketplaceKind::Aws), "AWS");
        assert_eq!(marketplace_kind_str(CloudMarketplaceKind::Azure), "Azure");
        assert_eq!(
            marketplace_kind_str(CloudMarketplaceKind::GoogleCloud),
            "GoogleCloud"
        );
        assert_eq!(marketplace_kind_str(CloudMarketplaceKind::Vercel), "Vercel");

        assert_eq!(
            parse_marketplace_kind("AWS"),
            Some(CloudMarketplaceKind::Aws)
        );
        assert_eq!(
            parse_marketplace_kind("aws"),
            Some(CloudMarketplaceKind::Aws)
        );
        assert_eq!(
            parse_marketplace_kind("Azure"),
            Some(CloudMarketplaceKind::Azure)
        );
        assert_eq!(
            parse_marketplace_kind("GoogleCloud"),
            Some(CloudMarketplaceKind::GoogleCloud)
        );
        assert_eq!(
            parse_marketplace_kind("google-cloud"),
            Some(CloudMarketplaceKind::GoogleCloud)
        );
        assert_eq!(
            parse_marketplace_kind("Vercel"),
            Some(CloudMarketplaceKind::Vercel)
        );
        assert_eq!(parse_marketplace_kind("unknown"), None);

        assert_eq!(normalize_marketplace_status("active"), MP_STATUS_ACTIVE);
        assert_eq!(normalize_marketplace_status("Active"), MP_STATUS_ACTIVE);
        assert_eq!(
            normalize_marketplace_status("suspended"),
            MP_STATUS_SUSPENDED
        );
        assert_eq!(
            normalize_marketplace_status("cancelled"),
            MP_STATUS_CANCELLED
        );
        assert_eq!(
            normalize_marketplace_status("canceled"),
            MP_STATUS_CANCELLED
        );
        assert_eq!(normalize_marketplace_status("pending"), MP_STATUS_PENDING);

        assert_eq!(
            project_subscription_status_for_marketplace("Cancelled"),
            "canceled"
        );
        assert_eq!(
            project_subscription_status_for_marketplace("Suspended"),
            "unpaid"
        );
        assert_eq!(
            project_subscription_status_for_marketplace("Pending"),
            "incomplete"
        );
        assert_eq!(
            project_subscription_status_for_marketplace("Active"),
            "active"
        );

        let claim = PendingMarketplaceClaim {
            marketplace: CloudMarketplaceKind::GoogleCloud,
            external_id: "acct-123".to_string(),
            completed: false,
            expires_at: Utc::now() + ChronoDuration::hours(24),
        };
        let details = build_purchase_details_payload(&claim, "buyer@acme.com", vec![]);
        assert_eq!(details["marketplace"], "GoogleCloud");
        assert_eq!(details["marketplaceName"], "Google Cloud Marketplace");
        assert_eq!(details["status"], "Pending");
        assert_eq!(details["buyerId"], "acct-123");
        assert_eq!(details["signedInEmail"], "buyer@acme.com");
        assert_eq!(details["canCreateProject"], true);
        let mut completed_claim = claim;
        completed_claim.completed = true;
        let active_details =
            build_purchase_details_payload(&completed_claim, "buyer@acme.com", vec![]);
        assert_eq!(active_details["status"], "Active");

        assert_eq!(
            legacy_marketplace_kind_str(CloudMarketplaceKind::Vercel),
            "vercel"
        );
        let mut bounded = HashSet::new();
        record_bounded_event(&mut bounded, 2, "a:1".to_string());
        record_bounded_event(&mut bounded, 2, "a:2".to_string());
        record_bounded_event(&mut bounded, 2, "a:3".to_string());
        assert_eq!(bounded.len(), 1);
        assert!(bounded.contains("a:3"));
        assert_eq!(
            azure_oauth_token_url(None, "tenant-1"),
            "https://login.microsoftonline.com/tenant-1/oauth2/v2.0/token"
        );
        assert_eq!(
            azure_oauth_token_url(Some("http://127.0.0.1/tok"), "tenant-1"),
            "http://127.0.0.1/tok"
        );
    }
}
