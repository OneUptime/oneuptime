//! PostgreSQL-backed Cloud & Self-Hosted Marketplace store (`GlobalConfig`,
//! `MarketplaceSubscription`, `MarketplaceUsageReport`, `MarketplaceCharge`,
//! `VercelMarketplaceInstallation`) and HTTP routers (`#13706`).

use crate::caller::{thrown, Caller};
use crate::cloud_marketplace_adapters::{
    MarketplacePurchase, MarketplacePurchaseFacts, PurchaseStatus,
};
use crate::cloud_marketplace_usage::{
    effective_status, opt_purchase_of, resumes_billing, select_purchases, write_purchase,
};
use crate::marketplace::{
    purchase_cookies, CloudMarketplaceKind, PendingMarketplaceClaim, ResolvedMarketplacePurchase,
    SelfHostedUsageState, SelfHostedUsageStore, StoredSelfHostedBilling,
    MARKETPLACE_PURCHASE_TTL_HOURS,
};
use crate::pg_billing::{EndedBy, SubscriptionsToEnd};
use crate::plan_change_notices::SubscriptionNotices;
use crate::stripe_prepaid::NOTHING_CHARGED;
use async_trait::async_trait;
use aws_lc_rs::digest;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_ai::store::pg::add_ai_credits;
use ou_auth::HttpProtocol;
use ou_billing::{
    BalanceRecharged, BillingError, MarketplaceBalanceRecharge, MarketplaceBalanceType,
    SubscriptionPlan,
};
use ou_notifications::sms_or_call_auto_recharge::add_sms_or_call_balance;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::fmt;
use uuid::Uuid;

mod ended_purchase;
mod new_project;
mod routes;
mod seed;
mod usage_summary;
pub(crate) use ended_purchase::{
    one_billing_change_at_a_time, with_an_ended_purchase, ProjectToMove,
};
pub use new_project::NewProjects;
pub(crate) use new_project::{insert_marketplace_project, refuse_taken_name, MarketplaceProject};
pub use routes::*;

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();
const MAX_NEW_PROJECT_NAME_LENGTH: usize = 100;

/// A purchase billing a project, as `MarketplaceSubscription.status` stores it
/// (`Common/Types/Marketplace/MarketplaceSubscriptionStatus.ts`).
pub const MP_STATUS_ACTIVE: &str = "Active";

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
    /// The answer that sends the buyer there (`sendBuyerToPurchasePage`), over `protocol`;
    /// `claimed` is where a claimed purchase goes.
    fn into_redirect(self, claimed: &str, protocol: HttpProtocol) -> Response {
        let to = |page: String| (StatusCode::SEE_OTHER, [(header::LOCATION, page)]);
        match self {
            Self::Linked(project_id) => to(billing_page(project_id)).into_response(),
            Self::Claim(token) => {
                let cookies = purchase_cookies(&token, protocol);
                (cookies, to(claimed.to_string())).into_response()
            }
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
    /// What the purchase page answers `caller`.
    fn into_response(self, caller: &Caller) -> Response {
        match self {
            Self::AlreadyClaimed => thrown(
                StatusCode::CONFLICT,
                "This purchase has already been claimed.",
            ),
            Self::BadRequest(msg) => thrown(StatusCode::BAD_REQUEST, &msg),
            Self::Storage(failure) => caller.failed(failure),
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
const SET_UP_FOR_ANOTHER_PROJECT: &str = "This purchase is already set up for a project you are not a member of. Ask one of its Project Owners to invite you.";

/// `ProjectService.onBeforeCreate`: only master admins make projects on this server.
const PROJECT_CREATION_RESTRICTED: &str = "Project creation is restricted to admin users only on this OneUptime Server. Please contact your server admin.";

/// What is said of a recharge when the database did not say whether it was written.
const RECHARGE_NOT_KNOWN: &str = "It is not known whether this recharge went through. Please look at the balance before you try again.";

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
    /// already, through a purchase that has not ended, bought from a reseller, or chosen by
    /// somebody who may not change how it is billed.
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
    /// Who hears that a purchase, and with it its project's subscription, changed.
    notices: SubscriptionNotices,
}

impl PgMarketplaceStore {
    /// Creates a new store backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            notices: SubscriptionNotices::default(),
        }
    }

    /// The same, telling `notices` of every purchase that changes a project's subscription.
    #[must_use]
    pub fn telling(mut self, notices: SubscriptionNotices) -> Self {
        self.notices = notices;
        self
    }

    /// Who hears that a purchase changed a project's subscription.
    pub(crate) fn notices(&self) -> &SubscriptionNotices {
        &self.notices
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
    pub(crate) async fn record_purchase(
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
                   "usageReportingId", "purchaserEmail", "externalState", "details",
                   "createdByActorType"
               )
               VALUES (1, $1, $2, $3, true, $4, NOW(), $5, $6, $7, $8, $9, $10, $11, $12, $13,
                       'System')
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
    /// marketplace spoke of changes (`updatePurchase`), and the project it pays for takes a new
    /// status with it. Rows Rust builds wrote with a lowercase marketplace are repaired to
    /// Node's spelling. Its ID and the project it pays for.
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
        let current_status = PurchaseStatus::parse(&current);
        let new_status = effective_status(current_status, purchase.status, project_id.is_some());
        let reset_usage_cursor = resumes_billing(current_status, new_status);
        let facts = &purchase.facts;
        let update = sqlx::query(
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
                   "usageReportedUntil" = CASE WHEN $14 THEN NOW() ELSE "usageReportedUntil" END,
                   "unreportedUsageInUSD" = CASE WHEN $14 THEN 0 ELSE "unreportedUsageInUSD" END,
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
        .bind(reset_usage_cursor);
        write_purchase(
            &self.pool,
            &self.notices,
            id,
            update,
            project_id.zip(new_status),
        )
        .await
        .map_err(mp_err_str)?;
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
        let id: Uuid = row.try_get("_id").map_err(mp_err_str)?;
        let raw_mp: String = row.try_get("marketplace").map_err(mp_err_str)?;
        let Some(marketplace) = parse_marketplace_kind(&raw_mp) else {
            return Ok(None);
        };
        let external_id: String = row.try_get("externalSubscriptionId").map_err(mp_err_str)?;
        let status: String = row.try_get("status").map_err(mp_err_str)?;
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(mp_err_str)?;
        let expires_at: DateTime<Utc> = row.try_get("claimTokenExpiresAt").map_err(mp_err_str)?;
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

    /// The purchase a marketplace knows by `external_subscription_id` (`findPurchase`): AWS's
    /// license ARN, Microsoft's SaaS subscription, Google's procurement account.
    pub async fn find_purchase(
        &self,
        marketplace: CloudMarketplaceKind,
        external_subscription_id: &str,
    ) -> Result<Option<MarketplacePurchase>, String> {
        let row = sqlx::query(select_purchases!(
            r#""marketplace" IN ($1, $2) AND "externalSubscriptionId" = $3 LIMIT 1"#
        ))
        .bind(marketplace_kind_str(marketplace))
        .bind(legacy_marketplace_kind_str(marketplace))
        .bind(external_subscription_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        opt_purchase_of(row.as_ref()).map_err(mp_err_str)
    }

    /// The purchase billed through `entitlement_id` (`findPurchaseByEntitlementId`): AWS's
    /// agreement, Google's order.
    pub async fn find_purchase_by_entitlement_id(
        &self,
        marketplace: CloudMarketplaceKind,
        entitlement_id: &str,
    ) -> Result<Option<MarketplacePurchase>, String> {
        let row = sqlx::query(select_purchases!(
            r#""marketplace" IN ($1, $2) AND "externalEntitlementId" = $3 LIMIT 1"#
        ))
        .bind(marketplace_kind_str(marketplace))
        .bind(legacy_marketplace_kind_str(marketplace))
        .bind(entitlement_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        opt_purchase_of(row.as_ref()).map_err(mp_err_str)
    }

    /// The purchase carries on under the marketplace's new ID for it: an AWS renewal's new
    /// license (`AwsMarketplaceInbound.handleLicenseUpdated`).
    pub async fn set_external_subscription_id(
        &self,
        purchase_id: Uuid,
        external_subscription_id: &str,
    ) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "externalSubscriptionId" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(purchase_id)
        .bind(external_subscription_id)
        .execute(&self.pool)
        .await
        .map_err(mp_err_str)?;
        Ok(())
    }

    /// Completes an out-of-order AWS renewal (`handleAgreementCreated`) when `License Updated`
    /// for `agreement_id` arrived first and created an unlinked placeholder row: deletes the
    /// duplicate unlinked row inside the same transaction (freeing the unique
    /// `(marketplace, externalSubscriptionId)` constraint) and moves `purchase_id` onto the
    /// new agreement, license ARN, and facts. Returns `false` if no unlinked row exists.
    pub(crate) async fn adopt_unlinked_aws_renewal(
        &self,
        purchase_id: Uuid,
        agreement_id: &str,
    ) -> Result<bool, String> {
        let mut tx = self.pool.begin().await.map_err(mp_err_str)?;
        let row = sqlx::query(select_purchases!(
            r#""marketplace" IN ($1, $2) AND "externalEntitlementId" = $3
               AND "_id" <> $4 AND "projectId" IS NULL LIMIT 1 FOR UPDATE"#
        ))
        .bind(marketplace_kind_str(CloudMarketplaceKind::Aws))
        .bind(legacy_marketplace_kind_str(CloudMarketplaceKind::Aws))
        .bind(agreement_id)
        .bind(purchase_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(mp_err_str)?;
        let Some(orphan) = opt_purchase_of(row.as_ref()).map_err(mp_err_str)? else {
            tx.rollback().await.map_err(mp_err_str)?;
            return Ok(false);
        };
        sqlx::query(r#"DELETE FROM "MarketplaceSubscription" WHERE "_id" = $1"#)
            .bind(orphan.id)
            .execute(&mut *tx)
            .await
            .map_err(mp_err_str)?;
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription"
               SET "externalSubscriptionId" = $2,
                   "externalEntitlementId" = $3,
                   "externalCustomerId" = COALESCE($4, "externalCustomerId"),
                   "externalOfferId" = COALESCE($5, "externalOfferId"),
                   "externalState" = COALESCE($6, "externalState"),
                   "details" = COALESCE($7, "details"),
                   "lastSyncedAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(purchase_id)
        .bind(&orphan.external_subscription_id)
        .bind(agreement_id)
        .bind(orphan.external_customer_id.as_deref())
        .bind(orphan.external_offer_id.as_deref())
        .bind(orphan.external_state.as_deref())
        .bind(orphan.details.as_ref())
        .execute(&mut *tx)
        .await
        .map_err(mp_err_str)?;
        tx.commit().await.map_err(mp_err_str)?;
        Ok(true)
    }

    /// The purchase, as the marketplace code reads it (`findPurchaseById`).
    pub async fn purchase(&self, id: Uuid) -> Result<Option<MarketplacePurchase>, String> {
        let row = sqlx::query(select_purchases!(r#""_id" = $1"#))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(mp_err_str)?;
        opt_purchase_of(row.as_ref()).map_err(mp_err_str)
    }

    /// The purchase that bills a project (`findPurchaseForProject`): the one still in force if
    /// there is one, else the last one that did.
    pub(crate) async fn purchase_of_project(
        &self,
        project_id: Uuid,
    ) -> Result<Option<MarketplacePurchase>, String> {
        let row = sqlx::query(select_purchases!(
            r#""projectId" = $1
               ORDER BY LOWER("status") IN ('cancelled', 'canceled'), "linkedAt" DESC NULLS LAST
               LIMIT 1"#
        ))
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(mp_err_str)?;
        opt_purchase_of(row.as_ref()).map_err(mp_err_str)
    }

    /// Links the purchase to the project the buyer chose, with what the marketplace answered
    /// while activating it - its plan, entitlement and usage reporting ID - in one
    /// transaction (`MarketplacePurchases.linkToProject`, `createProject` and the database
    /// half of `ProjectService.moveBillingToMarketplace`): a new project is created billed
    /// by the marketplace from the start; an existing one is checked again - still there, and
    /// billed by no marketplace - and moves over. The claim token is spent, the usage clock
    /// starts at `now`, and the project's card subscriptions are taken off it: a job that is
    /// queued with the move ends each with a final invoice. A purchase that paid for it and has
    /// ended lets go of it, and what that one had not billed is not billed to this one. Refused,
    /// keeping nothing, when another request linked the purchase first. Answers the project.
    pub async fn link_to_project(
        &self,
        link: PurchaseLink<'_>,
    ) -> Result<Uuid, CompleteClaimError> {
        let mp = marketplace_kind_str(link.marketplace);
        let mut tx = self.pool.begin().await?;
        let (project_id, subscription_ids) = match link.target {
            LinkTarget::Existing(project_id) => {
                let Some(project) = ProjectToMove::hold(&mut tx, project_id).await? else {
                    return Err(CompleteClaimError::BadRequest(
                        "Target project not found.".to_string(),
                    ));
                };
                if project.is_billed_by_marketplace() {
                    return Err(CompleteClaimError::BadRequest(
                        ProjectRefusal::AlreadyBilledByMarketplace
                            .words()
                            .to_string(),
                    ));
                }
                project.leave_ended_purchase(&mut tx, link.now).await?;
                (project_id, project.subscription_ids)
            }
            LinkTarget::New { name, plan } => {
                let project = MarketplaceProject {
                    name,
                    owner: link.user_id,
                    marketplace: mp,
                    plan,
                    now: link.now,
                };
                let project_id = insert_marketplace_project(&mut tx, project).await?;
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
        let to_end = SubscriptionsToEnd {
            project_id,
            subscription_ids,
            ended_by: EndedBy::Marketplace,
        };
        to_end.queue_on(&mut tx).await?;
        tx.commit().await?;
        tracing::info!(
            "Marketplace purchase {} ({mp}) now bills project {project_id}.",
            link.purchase_id
        );
        Ok(project_id)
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

    /// Recharges one of `project_id`'s prepaid balances through `purchase`
    /// (`MarketplaceChargeService.recordBalanceRecharge`). The charge, which the purchase's next
    /// usage report bills, and what it adds to the balance are written in one transaction: a
    /// project is billed for what it got, wherever this server ends (#18233).
    pub async fn recharge_balance(
        &self,
        purchase: &MarketplacePurchase,
        project_id: Uuid,
        recharge: MarketplaceBalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        let amount_in_cents = (recharge.amount_in_usd * 100.0).round() as i64;
        let written = async {
            let mut tx = self.pool.begin().await?;
            sqlx::query(
                r#"INSERT INTO "MarketplaceCharge" (
                       "version", "marketplaceSubscriptionId", "projectId",
                       "marketplace", "balanceType", "amountInUSD", "isAutomatic",
                       "createdByActorType"
                   )
                   VALUES (1, $1, $2, $3, $4, ($5::float8)::numeric, $6, 'System')"#,
            )
            .bind(purchase.id)
            .bind(project_id)
            .bind(marketplace_kind_str(purchase.marketplace))
            .bind(recharge.balance_type.as_str())
            .bind(recharge.amount_in_usd)
            .bind(recharge.is_automatic)
            .execute(&mut *tx)
            .await?;
            let balance_afterwards = match recharge.balance_type {
                MarketplaceBalanceType::Ai => {
                    add_ai_credits(&mut tx, project_id, amount_in_cents).await?
                }
                MarketplaceBalanceType::SmsOrCall => {
                    let added = add_sms_or_call_balance(&mut tx, project_id, amount_in_cents);
                    added.await?.map(i64::from)
                }
            };
            balance_afterwards
                .map(|balance_in_cents| (tx, balance_in_cents))
                .ok_or(sqlx::Error::RowNotFound)
        };
        let (tx, balance_in_cents) = written.await.map_err(|error| {
            tracing::error!(%error, "A balance of project {project_id} could not be recharged through its marketplace, so nothing was charged");
            BillingError::ServiceUnavailable(NOTHING_CHARGED.to_string())
        })?;
        tx.commit().await.map_err(|error| {
            tracing::error!(%error, "The database did not say whether the recharge of a balance of project {project_id} through its marketplace was written: it was charged and added, or neither");
            BillingError::PaymentOutcomeUnknown(RECHARGE_NOT_KNOWN.to_string())
        })?;
        Ok(BalanceRecharged::Credited {
            amount_in_cents,
            balance_in_cents,
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caller::caller_with_headers;
    use axum::http::HeaderMap;
    use ou_base_api::InMemoryAuthResolver;
    use ou_billing::SubscriptionPlans;
    use std::sync::Arc;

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
        let resolver = Arc::new(InMemoryAuthResolver::new("purchase-page"));
        let buyer = caller_with_headers(resolver, HeaderMap::new());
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
            assert_eq!(refused.into_response(&buyer).status(), status);
        }

        // What early Rust builds wrote, which every lookup still matches.
        for (kind, legacy) in [
            (CloudMarketplaceKind::Aws, "aws"),
            (CloudMarketplaceKind::Azure, "azure"),
            (CloudMarketplaceKind::GoogleCloud, "google-cloud"),
            (CloudMarketplaceKind::Vercel, "vercel"),
        ] {
            assert_eq!(legacy_marketplace_kind_str(kind), legacy);
            assert_eq!(parse_marketplace_kind(legacy), Some(kind));
        }
    }
}
