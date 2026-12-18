//! PostgreSQL-backed Cloud & Self-Hosted Marketplace store (`GlobalConfig`,
//! `MarketplaceSubscription`, `MarketplaceUsageReport`, `MarketplaceCharge`,
//! `VercelMarketplaceInstallation`) and HTTP routers (`#13706`).

use crate::billing::StripeBillingProvider;
use crate::caller::{sent, thrown, thrown_error, with_callers, Caller, EeAuth};
use crate::cloud_marketplace_adapters::{
    ActivationRefusal, CloudMarketplaceAdapters, CloudMarketplaceSettings, MarketplacePurchase,
    MarketplacePurchaseFacts, PurchaseStatus,
};
use crate::cloud_marketplace_usage::{
    effective_status, purchase_of, report_unreleased, select_purchases,
    set_marketplace_billing_status,
};
use crate::marketplace::{
    claim_key, constant_time_secret_eq, is_azure_webhook_call, is_foreign_page_request,
    posted_token, redirect_with_claim_cookie, refused_arrival, CloudMarketplaceKind,
    MarketplacePurchaseResolver, MarketplaceTokenRefusal, PendingMarketplaceClaim,
    ResolvedMarketplacePurchase, SelfHostedUsageState, SelfHostedUsageStore,
    StoredSelfHostedBilling, AWS_EVENTS_SECRET_HEADER, CHOOSE_A_PROJECT, MARKETPLACE_CLAIM_COOKIE,
    MARKETPLACE_PURCHASE_TTL_HOURS, NOT_FROM_ONEUPTIME, NO_PURCHASE_WAITING, PLEASE_SIGN_IN,
    PROJECT_USAGE_READ_PERMISSIONS, USAGE_NOT_YOURS, VERCEL_SIGN_IN_EXPIRED,
    VERCEL_SIGN_IN_UNCHECKED,
};
use crate::marketplace_clients::{
    confirm_azure_webhook_operation, parse_aws_marketplace_event, parse_gcp_pubsub_event,
    HttpMarketplacePurchaseResolver, OidcJwtVerifier, AZURE_MARKETPLACE_API_RESOURCE_ID,
    AZURE_SAAS_API_BASE_URL, GOOGLE_OIDC_ISSUERS, GOOGLE_OIDC_JWKS_URL,
};
use crate::pg_billing::{subscription_plans_from_env, PgBillingStore, PgPayAsYouGoService};
use crate::server::{is_billing_enabled, stripe_client};
use crate::vercel_marketplace_provider::VercelClient;
use async_trait::async_trait;
use aws_lc_rs::digest;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user;
use ou_billing::{SubscriptionPlan, SubscriptionPlans};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use parking_lot::RwLock;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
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

/// What the buyer chose for `POST /marketplace/purchase/complete` to link the purchase to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimProjectTarget {
    /// One of their projects.
    Existing(Uuid),
    /// A new project, owned by them.
    CreateNew {
        /// Its name, as typed.
        name: String,
        /// The plan it starts on (a monthly or yearly price ID), empty when none was picked.
        plan_id: String,
    },
}

/// Where a buyer arriving from a marketplace goes ([`PgMarketplaceStore::record_arrival`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arrival {
    /// The purchase pays for this project already: its billing page.
    Linked(Uuid),
    /// The purchase page, with this claim token in the browser's cookie.
    Claim(String),
}

impl Arrival {
    /// The answer that sends the buyer there (`sendBuyerToPurchasePage`); `claimed` is where
    /// a claimed purchase goes.
    fn into_redirect(self, claimed: &str) -> Response {
        match self {
            Self::Linked(project_id) => (
                StatusCode::SEE_OTHER,
                [(header::LOCATION, billing_page(project_id))],
            )
                .into_response(),
            Self::Claim(token) => redirect_with_claim_cookie(&token, claimed),
        }
    }
}

/// A project's billing page in the Dashboard (`getProjectBillingRoute`).
fn billing_page(project_id: Uuid) -> String {
    format!("/dashboard/{project_id}/settings/billing")
}

/// What a purchase is linked to ([`PgMarketplaceStore::link_to_project`]).
#[derive(Debug, Clone, Copy)]
pub enum LinkTarget<'a> {
    /// One of the buyer's projects.
    Existing(Uuid),
    /// A new project, owned by the buyer, on `plan`.
    New {
        name: &'a str,
        plan: &'a SubscriptionPlan,
    },
}

/// A purchase to link: what the buyer chose, and what the marketplace answered.
#[derive(Debug, Clone, Copy)]
pub struct PurchaseLink<'a> {
    pub purchase_id: Uuid,
    pub marketplace: CloudMarketplaceKind,
    /// Who links it.
    pub user_id: Uuid,
    pub target: LinkTarget<'a>,
    /// What the marketplace said while activating it.
    pub facts: &'a MarketplacePurchaseFacts,
    pub now: DateTime<Utc>,
}

/// A purchase linked: the project it pays for, and the card subscriptions that project had,
/// to be ended now, each with a final invoice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedPurchase {
    pub project_id: Uuid,
    pub card_subscriptions: Vec<String>,
}

/// Errors from linking a marketplace purchase to a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompleteClaimError {
    /// Another request already linked this purchase (`409 Conflict`).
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

impl std::error::Error for CompleteClaimError {}

impl CompleteClaimError {
    /// What the purchase page is answered.
    fn into_response(self) -> Response {
        match self {
            Self::AlreadyClaimed => thrown(
                StatusCode::CONFLICT,
                "This purchase has already been claimed.",
            ),
            Self::BadRequest(msg) => thrown(StatusCode::BAD_REQUEST, &msg),
            Self::Storage(msg) => db_error(msg),
        }
    }
}

impl From<sqlx::Error> for CompleteClaimError {
    fn from(err: sqlx::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

/// Who may move a project's billing onto a marketplace purchase: its owners and the people
/// who manage its billing, the same rule as Change Plan (`MarketplacePurchaseClaim`).
const MAY_LINK_A_PURCHASE: &[&str] = &["ProjectOwner", "ManageProjectBilling"];

/// `MarketplacePurchaseClaim.validateChoice`: the chosen project is none of the buyer's.
const NOT_A_MEMBER_OF_THE_PROJECT: &str = "You are not a member of this project.";

/// `MarketplacePurchaseClaim.validateChoice`: neither a project nor a new one was chosen.
const CHOOSE_A_PROJECT_OR_NAME_ONE: &str = "Choose a project for this purchase, or name a new one.";

/// `MarketplacePurchaseClaim.validateChoice`: the new project's plan is none of the plans.
const CHOOSE_A_PLAN: &str = "Choose a plan for the new project.";

/// `MarketplacePurchaseClaim.complete`: the purchase pays for a project the buyer is not in.
const SET_UP_FOR_ANOTHER_PROJECT: &str = "This purchase is already set up for a project you are not a member of. Ask that project's owner to invite you.";

/// `ProjectService.onBeforeCreate`: only master admins make projects on this server.
const PROJECT_CREATION_RESTRICTED: &str = "Project creation is restricted to admin users only on this OneUptime Server. Please contact your server admin.";

/// Where purchases are completed one at a time (`COMPLETE_LOCK_NAMESPACE`).
const COMPLETE_LOCK_NAMESPACE: &str = "marketplace-purchase-complete";

/// Why one of the buyer's projects cannot take a purchase
/// (`MarketplacePurchaseProjectRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProjectRefusal {
    AlreadyBilledByMarketplace,
    BoughtFromReseller,
    NotBillingManager,
}

impl ProjectRefusal {
    /// `MarketplacePurchaseClaim.getRefusal`, in its order: billed by a marketplace
    /// already, bought from a reseller, or chosen by somebody who may not change how it is
    /// billed.
    fn of(is_billed_by_marketplace: bool, is_resold: bool, may_link: bool) -> Option<Self> {
        if is_billed_by_marketplace {
            Some(Self::AlreadyBilledByMarketplace)
        } else if is_resold {
            Some(Self::BoughtFromReseller)
        } else if !may_link {
            Some(Self::NotBillingManager)
        } else {
            None
        }
    }

    /// The value the purchase page reads (`MarketplacePurchaseProjectRefusal`).
    const fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyBilledByMarketplace => "already_billed_by_marketplace",
            Self::BoughtFromReseller => "bought_from_reseller",
            Self::NotBillingManager => "not_billing_manager",
        }
    }

    /// `MarketplacePurchaseClaim.describeRefusal`.
    const fn words(self) -> &'static str {
        match self {
            Self::AlreadyBilledByMarketplace => {
                "This project is already billed through a cloud marketplace purchase."
            }
            Self::BoughtFromReseller => {
                "This project was bought from a OneUptime reseller, which bills it."
            }
            Self::NotBillingManager => {
                "Only the Project Owners, or people who manage its billing, can change how it is billed."
            }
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

    /// Records the purchase a marketplace resolved a buyer's token to (`recordPurchase`), and
    /// a new claim token for the buyer's browser (`issueClaimToken`): the 64-character hex
    /// token to place in the HttpOnly cookie.
    pub async fn record_claim(
        &self,
        marketplace: CloudMarketplaceKind,
        purchase: &ResolvedMarketplacePurchase,
    ) -> Result<String, String> {
        let (id, _) = self.record_purchase(marketplace, purchase).await?;
        self.issue_claim_token(id).await
    }

    /// Where a buyer arriving from a marketplace goes (`recordPurchase`, then
    /// `sendBuyerToPurchasePage`): the purchase is recorded, and one that pays for a project
    /// already takes them to it; any other is claimed for their browser.
    pub async fn record_arrival(
        &self,
        marketplace: CloudMarketplaceKind,
        purchase: &ResolvedMarketplacePurchase,
    ) -> Result<Arrival, String> {
        match self.record_purchase(marketplace, purchase).await? {
            (_, Some(project_id)) => Ok(Arrival::Linked(project_id)),
            (id, None) => Ok(Arrival::Claim(self.issue_claim_token(id).await?)),
        }
    }

    /// A new claim token for the buyer's browser (`issueClaimToken`): only its hash is kept,
    /// and a later claim replaces an earlier one.
    async fn issue_claim_token(&self, purchase_id: Uuid) -> Result<String, String> {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let token_hash = hex::encode(digest::digest(&digest::SHA256, token.as_bytes()));
        let expires_at = Utc::now() + ChronoDuration::hours(MARKETPLACE_PURCHASE_TTL_HOURS);
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "claimTokenHash" = $2, "claimTokenExpiresAt" = $3, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(purchase_id)
        .bind(&token_hash)
        .bind(expires_at)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(token)
    }

    /// Writes down what a marketplace said of a purchase (`recordPurchase`), creating its
    /// record the first time it is heard of: its ID and the project it pays for. A purchase
    /// new here is never Active, as nobody has linked it to a project yet; one on record takes
    /// the status the marketplace reports as `updatePurchase` takes it.
    async fn record_purchase(
        &self,
        marketplace: CloudMarketplaceKind,
        purchase: &ResolvedMarketplacePurchase,
    ) -> Result<(Uuid, Option<Uuid>), String> {
        if let Some(recorded) = self.refresh_purchase(marketplace, purchase).await? {
            return Ok(recorded);
        }
        let facts = &purchase.facts;
        let status = match purchase.status {
            Some(PurchaseStatus::Suspended) => PurchaseStatus::Suspended,
            Some(PurchaseStatus::Cancelled) => PurchaseStatus::Cancelled,
            _ => PurchaseStatus::Pending,
        };
        let inserted: Option<Uuid> = sqlx::query_scalar(
            r#"INSERT INTO "MarketplaceSubscription" (
                   "version", "marketplace", "externalSubscriptionId", "status",
                   "isUsageMetered", "isFreeTrial", "lastSyncedAt", "externalCustomerId",
                   "externalEntitlementId", "externalOfferId", "externalPlanId", "quantity",
                   "usageReportingId", "purchaserEmail", "externalState", "details"
               )
               VALUES (1, $1, $2, $3, true, $4, NOW(), $5, $6, $7, $8, $9, $10, $11, $12, $13)
               ON CONFLICT ("marketplace", "externalSubscriptionId") DO NOTHING
               RETURNING "_id""#,
        )
        .bind(marketplace_kind_str(marketplace))
        .bind(&purchase.external_subscription_id)
        .bind(status.as_str())
        .bind(facts.is_free_trial.unwrap_or(false))
        .bind(facts.external_customer_id.as_deref())
        .bind(facts.external_entitlement_id.as_deref())
        .bind(facts.external_offer_id.as_deref())
        .bind(facts.external_plan_id.as_deref())
        .bind(facts.quantity)
        .bind(facts.usage_reporting_id.as_deref())
        .bind(facts.purchaser_email.as_deref())
        .bind(facts.external_state.as_deref())
        .bind(facts.details.as_ref())
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        if let Some(id) = inserted {
            return Ok((id, None));
        }
        // Another arrival for the same purchase - the landing page and the marketplace's
        // own notification come within a second of each other - wrote it first: this one
        // updates the row it wrote.
        self.refresh_purchase(marketplace, purchase)
            .await?
            .ok_or_else(|| "Marketplace purchase could not be recorded.".to_string())
    }

    /// The purchase on record, if it is, given what the marketplace said: only what the
    /// marketplace spoke of changes (`updatePurchase`), and a new status reaches the project it
    /// pays for. Rows Rust builds wrote with a lowercase marketplace are repaired to Node's
    /// spelling. Its ID and the project it pays for.
    async fn refresh_purchase(
        &self,
        marketplace: CloudMarketplaceKind,
        purchase: &ResolvedMarketplacePurchase,
    ) -> Result<Option<(Uuid, Option<Uuid>)>, String> {
        let mp = marketplace_kind_str(marketplace);
        let existing: Option<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "_id", "status", "projectId" FROM "MarketplaceSubscription"
               WHERE "marketplace" IN ($1, $2) AND "externalSubscriptionId" = $3
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(mp)
        .bind(legacy_marketplace_kind_str(marketplace))
        .bind(&purchase.external_subscription_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        let Some((id, current, project_id)) = existing else {
            return Ok(None);
        };
        let new_status = effective_status(
            PurchaseStatus::parse(&current),
            purchase.status,
            project_id.is_some(),
        );
        let facts = &purchase.facts;
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "marketplace" = $2,
                   "status" = COALESCE($3, "status"),
                   "externalCustomerId" = COALESCE($4, "externalCustomerId"),
                   "externalEntitlementId" = COALESCE($5, "externalEntitlementId"),
                   "externalOfferId" = COALESCE($6, "externalOfferId"),
                   "externalPlanId" = COALESCE($7, "externalPlanId"),
                   "quantity" = COALESCE($8, "quantity"),
                   "usageReportingId" = COALESCE($9, "usageReportingId"),
                   "purchaserEmail" = COALESCE($10, "purchaserEmail"),
                   "isFreeTrial" = COALESCE($11, "isFreeTrial"),
                   "externalState" = COALESCE($12, "externalState"),
                   "details" = COALESCE($13, "details"),
                   "lastSyncedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(mp)
        .bind(new_status.map(PurchaseStatus::as_str))
        .bind(facts.external_customer_id.as_deref())
        .bind(facts.external_entitlement_id.as_deref())
        .bind(facts.external_offer_id.as_deref())
        .bind(facts.external_plan_id.as_deref())
        .bind(facts.quantity)
        .bind(facts.usage_reporting_id.as_deref())
        .bind(facts.purchaser_email.as_deref())
        .bind(facts.is_free_trial)
        .bind(facts.external_state.as_deref())
        .bind(facts.details.as_ref())
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        if let (Some(status), Some(project_id)) = (new_status, project_id) {
            set_marketplace_billing_status(&self.pool, project_id, status).await?;
        }
        Ok(Some((id, project_id)))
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

    /// The purchase, as the marketplace code reads it (`findPurchaseById`).
    pub async fn purchase(&self, id: Uuid) -> Result<Option<MarketplacePurchase>, String> {
        let row = sqlx::query(select_purchases!(r#""_id" = $1"#))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(mp_err_str)?;
        Ok(row.as_ref().and_then(purchase_of))
    }

    /// Links the purchase to the project the buyer chose, with what the marketplace answered
    /// while activating it - its plan, entitlement and usage reporting ID - in one
    /// transaction (`MarketplacePurchases.linkToProject`, `createProject` and the database
    /// half of `ProjectService.moveBillingToMarketplace`): a new project is created billed
    /// by the marketplace from the start; an existing one is checked again - still there, and
    /// billed by no marketplace - and moves over. The claim token is spent, the usage clock
    /// starts at `now`, and the project's card subscriptions are taken off it, to be ended
    /// with a final invoice. Refused, keeping nothing, when another request linked the
    /// purchase first.
    pub async fn link_to_project(
        &self,
        link: PurchaseLink<'_>,
    ) -> Result<LinkedPurchase, CompleteClaimError> {
        let mp = marketplace_kind_str(link.marketplace);
        let mut tx = self.pool.begin().await?;
        let (project_id, card_subscriptions) = match link.target {
            LinkTarget::Existing(project_id) => {
                let project: Option<(Option<String>, Option<String>, Option<String>)> =
                    sqlx::query_as(
                        r#"SELECT "billingMarketplace", "paymentProviderSubscriptionId",
                                  "paymentProviderMeteredSubscriptionId"
                           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL
                           FOR UPDATE"#,
                    )
                    .bind(project_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                let Some((billed_by, flat, metered)) = project else {
                    return Err(CompleteClaimError::BadRequest(
                        "Target project not found.".to_string(),
                    ));
                };
                if billed_by.is_some() {
                    return Err(CompleteClaimError::BadRequest(
                        ProjectRefusal::AlreadyBilledByMarketplace
                            .words()
                            .to_string(),
                    ));
                }
                (project_id, [flat, metered].into_iter().flatten().collect())
            }
            LinkTarget::New { name, plan } => {
                let project_id = Uuid::new_v4();
                let trial = plan.trial_period().filter(|days| *days > 0);
                let project = MarketplaceProject {
                    name,
                    marketplace: mp,
                    plan_id: plan.monthly_plan_id(),
                    plan_name: Some(plan.name()),
                    trial_ends_at: trial.map(|days| link.now + ChronoDuration::days(days)),
                };
                insert_marketplace_project(&mut tx, project_id, link.user_id, project).await?;
                (project_id, Vec::new())
            }
        };
        let facts = link.facts;
        let linked = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "projectId" = $2,
                   "linkedByUserId" = $3,
                   "linkedAt" = $4,
                   "status" = 'Active',
                   "lastSyncedAt" = $4,
                   "usageReportedUntil" = $4,
                   "unreportedUsageInUSD" = 0,
                   "claimTokenHash" = NULL,
                   "claimTokenExpiresAt" = NULL,
                   "externalCustomerId" = COALESCE($5, "externalCustomerId"),
                   "externalEntitlementId" = COALESCE($6, "externalEntitlementId"),
                   "externalOfferId" = COALESCE($7, "externalOfferId"),
                   "externalPlanId" = COALESCE($8, "externalPlanId"),
                   "quantity" = COALESCE($9, "quantity"),
                   "usageReportingId" = COALESCE($10, "usageReportingId"),
                   "purchaserEmail" = COALESCE($11, "purchaserEmail"),
                   "isFreeTrial" = COALESCE($12, "isFreeTrial"),
                   "externalState" = COALESCE($13, "externalState"),
                   "details" = COALESCE($14, "details"),
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "projectId" IS NULL"#,
        )
        .bind(link.purchase_id)
        .bind(project_id)
        .bind(link.user_id)
        .bind(link.now)
        .bind(facts.external_customer_id.as_deref())
        .bind(facts.external_entitlement_id.as_deref())
        .bind(facts.external_offer_id.as_deref())
        .bind(facts.external_plan_id.as_deref())
        .bind(facts.quantity)
        .bind(facts.usage_reporting_id.as_deref())
        .bind(facts.purchaser_email.as_deref())
        .bind(facts.is_free_trial)
        .bind(facts.external_state.as_deref())
        .bind(facts.details.as_ref())
        .execute(&mut *tx)
        .await?;
        if linked.rows_affected() == 0 {
            return Err(CompleteClaimError::AlreadyClaimed);
        }
        let status = PurchaseStatus::Active.project_subscription_status();
        sqlx::query(
            r#"UPDATE "Project"
               SET "billingMarketplace" = $2,
                   "paymentProviderSubscriptionId" = NULL,
                   "paymentProviderMeteredSubscriptionId" = NULL,
                   "paymentProviderSubscriptionStatus" = $3,
                   "paymentProviderMeteredSubscriptionStatus" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .bind(mp)
        .bind(status)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::info!(
            "Marketplace purchase {} ({mp}) now bills project {project_id}.",
            link.purchase_id
        );
        Ok(LinkedPurchase {
            project_id,
            card_subscriptions,
        })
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

    /// A deleted project's purchases stop being billed against it
    /// (`MarketplacePurchases.unlinkProject`): they stay on record, as the marketplace still
    /// has them, so the buyer can link the same purchase to another project from the
    /// marketplace's link, or cancel it there. How many were unlinked.
    pub async fn unlink_project_subscription(&self, project_id: Uuid) -> Result<u64, String> {
        let res = sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "projectId" = NULL, "updatedAt" = NOW()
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
    /// The Vercel integration's credentials, on a server that sells through Vercel.
    pub vercel_client: Option<VercelClient>,
    /// Shared RS256 OIDC JWKS verifier.
    pub oidc_verifier: Arc<OidcJwtVerifier>,
    /// Outbound HTTP client for webhook operation confirmations.
    pub http_client: Client,
    /// Processed inbound webhook event IDs (`"{provider}:{event_id}"`) for replay protection.
    pub processed_events: RwLock<HashSet<String>>,
    /// Buyer marketplace token resolver (production HTTP clients by default).
    pub purchase_resolver: Arc<dyn MarketplacePurchaseResolver>,
    /// The marketplaces this server sells through, which activate a purchase as its buyer
    /// sets it up (`MarketplaceAdapters`).
    pub adapters: Arc<CloudMarketplaceAdapters>,
    /// The plans a new project can be created on (`SUBSCRIPTION_PLAN_*`).
    pub plans: SubscriptionPlans,
    /// Stripe, which ends a project's card subscriptions when a marketplace takes over its
    /// billing.
    pub stripe: Option<Arc<StripeBillingProvider>>,
    /// Where a purchase is completed one at a time (Valkey's locks on a server that has it).
    pub semaphore: Arc<Semaphore>,
    /// The cache a project's pay-as-you-go answers are kept in.
    pub cache: Option<Arc<dyn CacheBackend>>,
}

/// Never prints webhook secrets, bearer tokens, or OIDC tokens.
impl fmt::Debug for PgCloudMarketplaceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgCloudMarketplaceState")
            .field("is_billing_enabled", &self.is_billing_enabled)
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
            vercel_client: VercelClient::from_env(env),
            oidc_verifier,
            http_client,
            processed_events: RwLock::new(HashSet::new()),
            purchase_resolver,
            adapters: Arc::new(CloudMarketplaceAdapters::from_settings(
                &CloudMarketplaceSettings::from_env(env),
            )),
            plans: subscription_plans_from_env(env),
            stripe: stripe_client(env),
            semaphore: Arc::new(Semaphore::in_process()),
            cache: None,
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
    let arrival = state
        .store
        .record_arrival(CloudMarketplaceKind::Aws, &purchase)
        .await
        .map_err(db_error)?;
    Ok(arrival.into_redirect("/accounts/marketplace"))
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
    let arrival = state
        .store
        .record_arrival(CloudMarketplaceKind::Azure, &purchase)
        .await
        .map_err(db_error)?;
    let target = if !is_signed_in && state.microsoft_sign_in_configured {
        "/identity/microsoft/sign-in"
    } else {
        "/accounts/marketplace"
    };
    Ok(arrival.into_redirect(target))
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
    let arrival = state
        .store
        .record_arrival(CloudMarketplaceKind::GoogleCloud, &purchase)
        .await
        .map_err(db_error)?;
    Ok(arrival.into_redirect("/accounts/marketplace"))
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
) -> Result<(Uuid, Uuid, PendingMarketplaceClaim), Response> {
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
    Ok((sub_id, user_id, claim))
}

/// Whether the buyer may link a purchase to `project_id`, as
/// `MarketplacePurchaseClaim.validateChoice` asked before the marketplace is asked anything:
/// it is one of the buyer's projects and not blocked, and its refusal
/// ([`ProjectRefusal::of`]) is none. Refused in Node's words.
async fn assert_may_link(
    state: &PgCloudMarketplaceState,
    caller: &Caller,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<(), Response> {
    let project: Option<(bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "billingMarketplace" IS NOT NULL, "resellerId" IS NOT NULL,
                  COALESCE("isBlocked", false)
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(state.store.pool())
    .await
    .map_err(mp_err_str)
    .map_err(db_error)?;
    let buyer = caller
        .user_in_project(&user_id.to_string(), &project_id.to_string())
        .await
        .map_err(|err| thrown_error(&err))?;
    let (Some((is_billed_by_marketplace, is_resold, false)), Some(buyer)) = (project, buyer) else {
        return Err(thrown(StatusCode::BAD_REQUEST, NOT_A_MEMBER_OF_THE_PROJECT));
    };
    let may_link = buyer.holds_any_of(MAY_LINK_A_PURCHASE);
    match ProjectRefusal::of(is_billed_by_marketplace, is_resold, may_link) {
        Some(refusal) => Err(thrown(StatusCode::BAD_REQUEST, refusal.words())),
        None => Ok(()),
    }
}

/// One of the buyer's projects, as the purchase page lists it.
struct BuyerProject {
    id: Uuid,
    name: String,
    refusal: Option<ProjectRefusal>,
}

/// Every project the buyer belongs to and that is not blocked, by name, each with why
/// `purchase` cannot pay for it, if it cannot (`MarketplacePurchaseClaim.listProjects`):
/// listed rather than hidden, so a buyer who cannot find their project knows what to do
/// about it. The project the purchase already pays for is its own, not one billed by
/// another marketplace purchase.
async fn buyer_projects(
    state: &PgCloudMarketplaceState,
    caller: &Caller,
    user_id: Uuid,
    purchase: &MarketplacePurchase,
) -> Result<Vec<BuyerProject>, Response> {
    let rows: Vec<(Uuid, String, bool, bool)> = sqlx::query_as(
        r#"SELECT DISTINCT p."_id", p."name", p."billingMarketplace" IS NOT NULL,
                  p."resellerId" IS NOT NULL
           FROM "Project" p
           JOIN "TeamMember" tm ON tm."projectId" = p."_id"
           WHERE tm."userId" = $1
             AND tm."hasAcceptedInvitation" = true
             AND tm."deletedAt" IS NULL
             AND p."deletedAt" IS NULL
             AND NOT COALESCE(p."isBlocked", false)
           ORDER BY p."name" ASC"#,
    )
    .bind(user_id)
    .fetch_all(state.store.pool())
    .await
    .map_err(mp_err_str)
    .map_err(db_error)?;
    let mut projects = Vec::with_capacity(rows.len());
    for (id, name, is_billed_by_marketplace, is_resold) in rows {
        let buyer = caller
            .user_in_project(&user_id.to_string(), &id.to_string())
            .await
            .map_err(|err| thrown_error(&err))?;
        let may_link = buyer.is_some_and(|buyer| buyer.holds_any_of(MAY_LINK_A_PURCHASE));
        let is_billed_by_another = is_billed_by_marketplace && purchase.project_id != Some(id);
        projects.push(BuyerProject {
            id,
            name,
            refusal: ProjectRefusal::of(is_billed_by_another, is_resold, may_link),
        });
    }
    Ok(projects)
}

/// The plans a new project can be created on: every plan with a list price
/// (`MarketplacePurchaseClaim.getPlans`).
fn purchase_plans(plans: &SubscriptionPlans) -> Vec<Value> {
    plans
        .plans()
        .iter()
        .filter(|plan| !plan.is_custom_pricing())
        .filter_map(|plan| {
            let plan_id = plan.monthly_plan_id().filter(|id| !id.is_empty())?;
            Some(serde_json::json!({
                "planId": plan_id,
                "name": plan.name(),
                "monthlyPricePerUserInUSD": plan.monthly_subscription_amount_in_usd(),
                "isCustomPricing": false,
            }))
        })
        .collect()
}

/// Whether `user_id` may create a project here: a master admin always, anybody else unless
/// a master admin restricted project creation (`DatabaseConfig.shouldDisableUserProjectCreation`).
/// Also the buyer's email.
async fn may_create_project(pool: &PgPool, user_id: Uuid) -> Result<(String, bool), Response> {
    let user: Option<(String, bool)> = sqlx::query_as(
        r#"SELECT "email", COALESCE("isMasterAdmin", false) FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(mp_err_str)
    .map_err(db_error)?;
    let Some((email, is_master_admin)) = user else {
        return Err(thrown(StatusCode::BAD_REQUEST, "User not found."));
    };
    let is_restricted: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableUserProjectCreation", false) FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await
    .map_err(mp_err_str)
    .map_err(db_error)?
    .unwrap_or(false);
    Ok((email, is_master_admin || !is_restricted))
}

/// The purchase a claim was issued for, refused as gone when it no longer is.
async fn claimed_purchase_record(
    state: &PgCloudMarketplaceState,
    purchase_id: Uuid,
) -> Result<MarketplacePurchase, Response> {
    state
        .store
        .purchase(purchase_id)
        .await
        .map_err(db_error)?
        .ok_or_else(|| thrown(StatusCode::BAD_REQUEST, "This purchase was not found."))
}

/// What the purchase page shows of a purchase (`MarketplacePurchaseClaim.getDetails`): what
/// the marketplace said of it and its buyer, the projects it can be linked to, and the plans
/// a new project can start on.
async fn pg_purchase_details_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let (purchase_id, user_id, _) = pg_claimed_purchase(&state, &headers, &caller).await?;
    let purchase = claimed_purchase_record(&state, purchase_id).await?;
    let (email, can_create_project) = may_create_project(state.store.pool(), user_id).await?;
    let facts: (Option<String>, bool) = sqlx::query_as(
        r#"SELECT "purchaserEmail", COALESCE("isFreeTrial", false)
           FROM "MarketplaceSubscription" WHERE "_id" = $1"#,
    )
    .bind(purchase_id)
    .fetch_one(state.store.pool())
    .await
    .map_err(mp_err_str)
    .map_err(db_error)?;
    let projects = buyer_projects(&state, &caller, user_id, &purchase).await?;
    let linked_project_id = purchase
        .project_id
        .filter(|linked| projects.iter().any(|project| project.id == *linked));
    let projects: Vec<Value> = projects
        .into_iter()
        .map(|project| {
            let mut item = serde_json::json!({
                "id": project.id.to_string(),
                "name": project.name,
                "isEligible": project.refusal.is_none(),
            });
            if let Some(refusal) = project.refusal {
                item["refusal"] = serde_json::json!(refusal.as_str());
            }
            item
        })
        .collect();
    let status = purchase.status.unwrap_or(PurchaseStatus::Pending);
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "marketplace": purchase.marketplace.as_db_str(),
            "marketplaceName": purchase.marketplace.display_name(),
            "status": status.as_str(),
            "buyerId": purchase.external_customer_id,
            "buyerEmail": facts.0,
            "marketplacePlan": purchase.external_plan_id,
            "isFreeTrial": facts.1,
            "linkedProjectId": linked_project_id.map(|id| id.to_string()),
            "signedInEmail": email,
            "projects": projects,
            "plans": purchase_plans(&state.plans),
            "canCreateProject": can_create_project,
        })),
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
    project_id: Option<Value>,
    project_name: Option<String>,
    plan_id: Option<String>,
    new_project: Option<NewProjectChoice>,
}

/// The project the buyer chose (`MarketplaceAPI`'s `purchase/complete`): `projectId` when it
/// is an ID, else a new one named by `projectName` (and `newProject`) on `planId`. `None`
/// when they chose neither, which is refused once the purchase is read.
fn parse_claim_project_target(raw_body: &[u8]) -> Option<ClaimProjectTarget> {
    let body: PgPurchaseCompleteBody = serde_json::from_slice(raw_body).unwrap_or_default();
    match body.project_id {
        Some(Value::String(raw)) => Uuid::parse_str(raw.trim())
            .ok()
            .map(ClaimProjectTarget::Existing),
        Some(_) => None,
        None => body
            .project_name
            .map(|name| ClaimProjectTarget::CreateNew {
                name,
                plan_id: body.plan_id.unwrap_or_default(),
            })
            .or_else(|| {
                body.new_project.map(|np| ClaimProjectTarget::CreateNew {
                    name: np.name,
                    plan_id: np.plan_id.unwrap_or_default(),
                })
            }),
    }
}

/// A new project's name and plan, checked (`MarketplacePurchaseClaim.validateChoice`).
fn new_project_plan<'a>(
    plans: &'a SubscriptionPlans,
    name: &str,
    plan_id: &str,
) -> Result<&'a SubscriptionPlan, Response> {
    let name = name.trim();
    if name.is_empty() {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "Enter a name for the new project.",
        ));
    }
    if name.chars().count() > MAX_NEW_PROJECT_NAME_LENGTH {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!("A project name can be at most {MAX_NEW_PROJECT_NAME_LENGTH} characters."),
        ));
    }
    plans
        .by_id(plan_id)
        .filter(|plan| !plan.is_custom_pricing())
        .ok_or_else(|| thrown(StatusCode::BAD_REQUEST, CHOOSE_A_PLAN))
}

/// Links the purchase (`POST /marketplace/purchase/complete`,
/// `MarketplacePurchaseClaim.complete`), one completion of a purchase at a time, so two tabs,
/// or a double click, cannot activate it twice or link it to two projects. Answers the
/// project it now pays for, and where its billing page is.
async fn pg_purchase_complete_handler(
    State(state): State<Arc<PgCloudMarketplaceState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, Response> {
    if !state.is_billing_enabled {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let (purchase_id, user_id, _) = pg_claimed_purchase(&state, &headers, &caller).await?;
    let target = parse_claim_project_target(&raw_body);
    let lock = LockRequest {
        lock_timeout: Some(std::time::Duration::from_secs(60)),
        acquire_timeout: Some(std::time::Duration::from_secs(30)),
        ..LockRequest::new(COMPLETE_LOCK_NAMESPACE, purchase_id.to_string())
    };
    let held = state.semaphore.lock(lock).await;
    let held = held.map_err(|err| db_error(err.to_string()))?;
    let completed = complete_purchase(&state, &caller, purchase_id, user_id, target).await;
    report_unreleased(
        "marketplace purchase completion",
        state.semaphore.release(&held).await.err(),
    );
    let project_id = completed?;
    Ok((
        StatusCode::OK,
        [(header::SET_COOKIE, clear_claim_cookie_header())],
        Json(serde_json::json!({
            "projectId": project_id.to_string(),
            "redirectUrl": billing_page(project_id),
        })),
    )
        .into_response())
}

/// The buyer's choice, checked: one of their projects they may move over, or a new one with
/// a name and a plan.
enum Choice<'a> {
    Existing(Uuid),
    New {
        name: String,
        plan: &'a SubscriptionPlan,
    },
}

/// `MarketplacePurchaseClaim.complete`, under the purchase's lock: the buyer's choice checked
/// first, then the marketplace asked to activate the purchase - which, on Microsoft
/// Marketplace, is when billing starts - and only once it has it active is a project created
/// or moved over, linked with what the marketplace answered. A refusal from the marketplace
/// is shown to the buyer in its own words.
async fn complete_purchase(
    state: &PgCloudMarketplaceState,
    caller: &Caller,
    purchase_id: Uuid,
    user_id: Uuid,
    target: Option<ClaimProjectTarget>,
) -> Result<Uuid, Response> {
    let purchase = claimed_purchase_record(state, purchase_id).await?;
    // Already set up: the same answer again, for the same buyer.
    if let Some(linked) = purchase.project_id {
        let projects = buyer_projects(state, caller, user_id, &purchase).await?;
        if projects.iter().any(|project| project.id == linked) {
            return Ok(linked);
        }
        return Err(thrown(StatusCode::BAD_REQUEST, SET_UP_FOR_ANOTHER_PROJECT));
    }
    let target =
        target.ok_or_else(|| thrown(StatusCode::BAD_REQUEST, CHOOSE_A_PROJECT_OR_NAME_ONE))?;
    let choice = match target {
        ClaimProjectTarget::Existing(project_id) => {
            assert_may_link(state, caller, user_id, project_id).await?;
            Choice::Existing(project_id)
        }
        ClaimProjectTarget::CreateNew { name, plan_id } => {
            let plan = new_project_plan(&state.plans, &name, &plan_id)?;
            // Asked before the marketplace activates anything this could not then link.
            let (_, may_create) = may_create_project(state.store.pool(), user_id).await?;
            if !may_create {
                return Err(thrown(StatusCode::FORBIDDEN, PROJECT_CREATION_RESTRICTED));
            }
            Choice::New { name, plan }
        }
    };
    let marketplace = purchase.marketplace.display_name();
    let Some(adapter) = state.adapters.get(purchase.marketplace) else {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            &format!("{marketplace} is not available on this server."),
        ));
    };
    let activation = adapter.activate(&purchase).await.map_err(|refusal| match refusal {
        ActivationRefusal::Refused(words) => thrown(StatusCode::BAD_REQUEST, words),
        ActivationRefusal::Unreachable(err) => {
            tracing::error!(
                "Could not activate marketplace purchase {purchase_id} on {marketplace}: {}",
                err.message
            );
            thrown(
                StatusCode::BAD_REQUEST,
                &format!("We could not reach {marketplace} to set up your purchase. Please try again in a minute."),
            )
        }
    })?;
    let billing = PgBillingStore::new(state.store.pool().clone());
    let (target, served_before) = match &choice {
        Choice::Existing(project_id) => {
            let served = billing.read_served_projects(&[*project_id]).await;
            let served = served.map_err(mp_err_str).map_err(db_error)?;
            (LinkTarget::Existing(*project_id), served)
        }
        Choice::New { name, plan } => (
            LinkTarget::New {
                name: name.trim(),
                plan,
            },
            HashSet::new(),
        ),
    };
    let link = PurchaseLink {
        purchase_id,
        marketplace: purchase.marketplace,
        user_id,
        target,
        facts: &activation.facts,
        now: Utc::now(),
    };
    let linked = state
        .store
        .link_to_project(link)
        .await
        .map_err(CompleteClaimError::into_response)?;
    let project_id = linked.project_id;
    if let Choice::New { .. } = choice {
        // As for anyone who joins a project; one who has none is told by default.
        let pool = state.store.pool();
        let _ = seed_default_notification_settings_for_user(pool, project_id, user_id).await;
    } else {
        // A project the move serves again has its probe work made due now (#12697).
        let resumed = billing
            .resume_served_projects(&[project_id], &served_before, Utc::now())
            .await;
        resumed.map_err(mp_err_str).map_err(db_error)?;
    }
    end_card_subscriptions(state.stripe.as_deref(), &linked.card_subscriptions).await;
    let payg =
        PgPayAsYouGoService::new(Arc::new(billing), state.cache.clone(), state.plans.clone());
    payg.invalidate(project_id).await;
    Ok(project_id)
}

/// The card subscriptions of a project a marketplace now bills, each ended now and settled on
/// one final invoice for what it already owes (`BillingService.cancelSubscriptionWithFinalInvoice`).
/// Lenient, as Node's was: the marketplace already bills the project, so a cancellation that
/// does not go through is logged for follow-up rather than undoing the move.
async fn end_card_subscriptions(stripe: Option<&StripeBillingProvider>, subscriptions: &[String]) {
    for subscription_id in subscriptions {
        let cancelled = match stripe {
            Some(stripe) => stripe
                .cancel_subscription_with_final_invoice(subscription_id)
                .await
                .map_err(|err| err.to_string()),
            None => Err("Stripe is not configured.".to_string()),
        };
        if let Err(err) = cancelled {
            tracing::error!("Could not cancel subscription {subscription_id} with a final invoice after its project moved to marketplace billing: {err}");
        }
    }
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
    if state.vercel_client.is_none() {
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

/// A project billed through a marketplace, as it is made (`MarketplacePurchaseClaim.createProject`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MarketplaceProject<'a> {
    pub name: &'a str,
    pub marketplace: &'a str,
    pub plan_id: Option<&'a str>,
    pub plan_name: Option<&'a str>,
    /// When the trial of its plan ends.
    pub trial_ends_at: Option<DateTime<Utc>>,
}

/// Makes `project`, owned by `owner`, with what every new project has.
pub(crate) async fn insert_marketplace_project(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    owner: Uuid,
    project: MarketplaceProject<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "createdByUserId",
               "billingMarketplace", "paymentProviderPlanId", "planName", "trialEndsAt",
               "paymentProviderSubscriptionStatus",
               "paymentProviderMeteredSubscriptionStatus",
               "welcomeChecklistState"
           )
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'active', 'active',
                   '{"startedWithOutcomes": true}'::jsonb)"#,
    )
    .bind(id)
    .bind(project.name)
    .bind(format!("mp-{}", id.simple()))
    .bind(owner)
    .bind(project.marketplace)
    .bind(project.plan_id)
    .bind(project.plan_name)
    .bind(project.trial_ends_at)
    .execute(&mut **tx)
    .await?;
    seed_marketplace_project_defaults(tx, id, owner).await
}

/// Seeds all default project teams, permissions, creator membership, monitor/incident/alert/
/// maintenance/postmortem/security-case states, severities, priorities, and roles inside `tx`
/// matching Node's `ProjectService.onCreateSuccess` (`#14486` #1).
async fn seed_marketplace_project_defaults(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    owner_user_id: Uuid,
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
            .bind(owner_user_id)
            .execute(&mut **tx)
            .await?;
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

        // The plans a new project can start on: those with a list price and a monthly price.
        let plans = SubscriptionPlans::from_env([
            (
                "SUBSCRIPTION_PLAN_FREE",
                "Free,plan_free,plan_free_y,0,0,1,0",
            ),
            (
                "SUBSCRIPTION_PLAN_GROWTH",
                "Growth,plan_growth,plan_growth_y,22,220,2,14",
            ),
            (
                "SUBSCRIPTION_PLAN_ENTERPRISE",
                "Enterprise,plan_ent,plan_ent_y,-1,-1,3,14",
            ),
        ]);
        assert_eq!(
            purchase_plans(&plans),
            vec![
                serde_json::json!({
                    "planId": "plan_free", "name": "Free", "monthlyPricePerUserInUSD": 0,
                    "isCustomPricing": false,
                }),
                serde_json::json!({
                    "planId": "plan_growth", "name": "Growth", "monthlyPricePerUserInUSD": 22,
                    "isCustomPricing": false,
                }),
            ]
        );

        // What the buyer chose, as the purchase page sends it.
        let project = Uuid::new_v4();
        for (body, chosen) in [
            (
                serde_json::json!({ "projectId": project.to_string() }),
                Some(ClaimProjectTarget::Existing(project)),
            ),
            (serde_json::json!({ "projectId": "not-an-id" }), None),
            (
                serde_json::json!({ "projectId": 7, "projectName": "Acme" }),
                None,
            ),
            (
                serde_json::json!({ "projectName": "Acme", "planId": "plan_growth" }),
                Some(ClaimProjectTarget::CreateNew {
                    name: "Acme".to_string(),
                    plan_id: "plan_growth".to_string(),
                }),
            ),
            (
                serde_json::json!({ "newProject": { "name": "Acme" } }),
                Some(ClaimProjectTarget::CreateNew {
                    name: "Acme".to_string(),
                    plan_id: String::new(),
                }),
            ),
            (serde_json::json!({}), None),
        ] {
            let raw = serde_json::to_vec(&body).unwrap_or_default();
            assert_eq!(parse_claim_project_target(&raw), chosen, "{body}");
        }
        assert_eq!(parse_claim_project_target(b"{not json"), None);

        // What the purchase page is answered when the link is refused.
        for (refused, status) in [
            (CompleteClaimError::AlreadyClaimed, StatusCode::CONFLICT),
            (
                CompleteClaimError::BadRequest("Target project not found.".to_string()),
                StatusCode::BAD_REQUEST,
            ),
            (
                CompleteClaimError::Storage("the database is down".to_string()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            assert_eq!(refused.into_response().status(), status);
        }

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
