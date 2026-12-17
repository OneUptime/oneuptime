//! What each cloud marketplace has to do for OneUptime Cloud, whatever its API
//! looks like (`ee/Server/CloudMarketplace/MarketplaceAdapter.ts`,
//! `MarketplaceAdapters.ts`, `MarketplaceConfig.ts`, and the `*Adapter.ts` of
//! `AWS/`, `Azure/`, `GoogleCloud/` and `Vercel/`): read a purchase back, and
//! report one record of usage against it.

use crate::cloud_marketplace_apis::{
    AwsAgreement, AwsSellerApi, AwsUsageRecord, AzureSaasApi, AzureSaasSubscription,
    AzureSaasUsageEvent, AzureSaasUsageEventResult,
};
use crate::marketplace::{marketplace_usage_hour, CloudMarketplaceKind};
use crate::marketplace_api::{
    marketplace_http_client, MarketplaceApiError, MARKETPLACE_HTTP_TIMEOUT,
};
use crate::server::is_billing_enabled;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use serde_json::{json, Value};
use std::fmt;
use uuid::Uuid;

/// Marketplace-billed projects are charged in usage units of one US cent
/// (`MARKETPLACE_USAGE_UNIT_IN_USD`), on the one dimension every listing has.
pub const MARKETPLACE_USAGE_DIMENSION: &str = "usage_units";

/// Where a purchase stands, in OneUptime's words (`MarketplaceSubscriptionStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurchaseStatus {
    /// Bought, and not yet set up.
    Pending,
    /// Billing through the marketplace; the project is served.
    Active,
    /// The marketplace stopped billing it for now. Service pauses.
    Suspended,
    /// Ended.
    Cancelled,
}

impl PurchaseStatus {
    /// As stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Active => "Active",
            Self::Suspended => "Suspended",
            Self::Cancelled => "Cancelled",
        }
    }

    /// As stored, in any case Rust builds wrote it.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(Self::Pending),
            "active" => Some(Self::Active),
            "suspended" => Some(Self::Suspended),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// The status the linked project's subscription columns are given
    /// (`toProjectSubscriptionStatus`).
    pub fn project_subscription_status(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Suspended => "unpaid",
            Self::Cancelled => "canceled",
            Self::Pending => "incomplete",
        }
    }
}

/// A purchase, as `MarketplaceSubscription` holds it (`getPurchaseSelect`).
#[derive(Debug, Clone, PartialEq)]
pub struct MarketplacePurchase {
    pub id: Uuid,
    pub marketplace: CloudMarketplaceKind,
    pub external_subscription_id: String,
    pub external_customer_id: Option<String>,
    pub external_entitlement_id: Option<String>,
    pub external_offer_id: Option<String>,
    pub external_plan_id: Option<String>,
    pub quantity: Option<i32>,
    pub usage_reporting_id: Option<String>,
    pub status: Option<PurchaseStatus>,
    pub external_state: Option<String>,
    pub project_id: Option<Uuid>,
    pub linked_at: Option<DateTime<Utc>>,
    pub is_usage_metered: bool,
    pub usage_reported_until: Option<DateTime<Utc>>,
    pub unreported_usage_in_usd: f64,
    pub details: Option<Value>,
}

/// What a marketplace says of a purchase, to be written onto its record
/// (`MarketplacePurchaseFacts`): only what it said.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MarketplacePurchaseFacts {
    pub external_customer_id: Option<String>,
    pub external_entitlement_id: Option<String>,
    pub external_offer_id: Option<String>,
    pub external_plan_id: Option<String>,
    pub quantity: Option<i32>,
    pub usage_reporting_id: Option<String>,
    pub purchaser_email: Option<String>,
    pub is_free_trial: Option<bool>,
    pub external_state: Option<String>,
    pub details: Option<Value>,
}

/// Where a purchase stands on its marketplace (`MarketplaceStatus`).
#[derive(Debug, Clone, PartialEq)]
pub struct MarketplaceStatus {
    pub status: PurchaseStatus,
    pub facts: MarketplacePurchaseFacts,
}

/// One report of usage, as written down before it is sent (`MarketplaceUsageRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplaceUsageRecord {
    /// The report's own ID: Google Cloud's operation ID.
    pub report_id: Uuid,
    /// Whole usage units, above zero.
    pub quantity: u64,
    pub period_start: DateTime<Utc>,
    pub period_end: DateTime<Utc>,
    pub project_id: Uuid,
}

/// What a marketplace did with one record (`MarketplaceUsageResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageOutcome {
    /// It has it (or had the same record already).
    Accepted,
    /// It could not answer now: the same record is sent again later.
    Retry,
    /// It refused the record for good.
    Rejected,
}

/// What a marketplace said of one record (`MarketplaceUsageResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketplaceUsageResult {
    pub outcome: UsageOutcome,
    pub external_report_id: Option<String>,
    pub error: Option<String>,
    /// The marketplace refused because the purchase is no longer billable: the
    /// reporter reads its status again.
    pub is_purchase_inactive: bool,
}

impl MarketplaceUsageResult {
    fn accepted(external_report_id: Option<String>) -> Self {
        Self {
            outcome: UsageOutcome::Accepted,
            external_report_id,
            error: None,
            is_purchase_inactive: false,
        }
    }

    fn retry(error: impl Into<String>) -> Self {
        Self {
            outcome: UsageOutcome::Retry,
            external_report_id: None,
            error: Some(error.into()),
            is_purchase_inactive: false,
        }
    }

    fn rejected(error: impl Into<String>, is_purchase_inactive: bool) -> Self {
        Self {
            outcome: UsageOutcome::Rejected,
            external_report_id: None,
            error: Some(error.into()),
            is_purchase_inactive,
        }
    }

    /// A call that did not succeed (`err.isRetryable ? "retry" : "rejected"`).
    fn failed(err: MarketplaceApiError) -> Self {
        if err.is_retryable {
            Self::retry(err.message)
        } else {
            Self::rejected(err.message, false)
        }
    }
}

/// Where a report is filed in time (`MarketplaceUsageHour`): a minute before its
/// period ends, so in the hour its usage ends in.
pub fn filing_time(period_end: DateTime<Utc>) -> DateTime<Utc> {
    period_end - ChronoDuration::seconds(60)
}

/// What one cloud marketplace has to do for OneUptime (`MarketplaceAdapter`).
#[async_trait]
pub trait MarketplaceAdapter: Send + Sync + fmt::Debug {
    /// The marketplace.
    fn marketplace(&self) -> CloudMarketplaceKind;

    /// Whether the marketplace keeps one usage record per purchase and hour, and
    /// refuses any other in that hour as a duplicate (AWS, Microsoft).
    fn keeps_one_report_per_hour(&self) -> bool {
        self.marketplace().keeps_one_report_per_hour()
    }

    /// The purchase as the marketplace has it now, `None` when there is nothing to
    /// read it by yet.
    async fn fetch_status(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<Option<MarketplaceStatus>, MarketplaceApiError>;

    /// Sends one usage record. Never fails for a refusal: the result says so.
    async fn report_usage(
        &self,
        purchase: &MarketplacePurchase,
        record: &MarketplaceUsageRecord,
    ) -> MarketplaceUsageResult;
}

// ============================================================================
// Which marketplaces this server sells through (`MarketplaceConfig`)
// ============================================================================

/// The marketplaces this server sells through, read from its settings
/// (`MarketplaceConfig`): only where billing is enabled (OneUptime Cloud), and
/// only with every setting a marketplace needs - a half-configured marketplace
/// would take a buyer's purchase and then be unable to activate or bill it.
#[derive(Clone, Default)]
pub struct CloudMarketplaceSettings {
    aws: Option<(String, String)>,
    azure: Option<(String, String, String)>,
    vercel: bool,
}

/// Never prints a key or a secret.
impl fmt::Debug for CloudMarketplaceSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudMarketplaceSettings")
            .field("aws", &self.aws.is_some())
            .field("azure", &self.azure.is_some())
            .field("vercel", &self.vercel)
            .finish()
    }
}

impl CloudMarketplaceSettings {
    /// The settings in `env` (`isAwsConfigured`, `isAzureConfigured`,
    /// `isGoogleCloudConfigured`, `isVercelConfigured`).
    pub fn from_env(env: &EnvSource) -> Self {
        if !is_billing_enabled(env) {
            return Self::default();
        }
        let read = |name: &str| env.get_non_empty(name);
        let aws = match (
            read("AWS_MARKETPLACE_ACCESS_KEY_ID"),
            read("AWS_MARKETPLACE_SECRET_ACCESS_KEY"),
            read("AWS_MARKETPLACE_PRODUCT_CODE"),
            read("AWS_MARKETPLACE_EVENTS_SECRET"),
        ) {
            (Some(key), Some(secret), Some(_), Some(_)) => Some((key, secret)),
            _ => None,
        };
        let azure = match (
            read("AZURE_MARKETPLACE_TENANT_ID"),
            read("AZURE_MARKETPLACE_CLIENT_ID"),
            read("AZURE_MARKETPLACE_CLIENT_SECRET"),
        ) {
            (Some(tenant), Some(client), Some(secret)) => Some((tenant, client, secret)),
            _ => None,
        };
        Self {
            aws,
            azure,
            vercel: read("VERCEL_MARKETPLACE_CLIENT_ID").is_some()
                && read("VERCEL_MARKETPLACE_CLIENT_SECRET").is_some(),
        }
    }
}

// ============================================================================
// AWS Marketplace (`AwsMarketplaceAdapter`)
// ============================================================================

/// An AWS agreement's status in OneUptime's words (`AwsAgreementStatus.toStatus`):
/// one renewed, replaced or superseded continues under its successor, whose
/// events say where the purchase stands, so it answers nothing.
pub fn aws_agreement_status(status: &str) -> Option<PurchaseStatus> {
    match status {
        "ACTIVE" => Some(PurchaseStatus::Active),
        "CANCELLED" | "EXPIRED" | "TERMINATED" | "ARCHIVED" | "ROLLED_BACK" => {
            Some(PurchaseStatus::Cancelled)
        }
        _ => None,
    }
}

/// AWS Marketplace, SaaS with pay-as-you-go pricing: a purchase is a license,
/// metered with `BatchMeterUsage` against the buyer's account
/// (`AwsMarketplaceAdapter`).
#[derive(Debug)]
pub struct AwsMarketplaceAdapter {
    api: AwsSellerApi,
}

impl AwsMarketplaceAdapter {
    /// The adapter, with the seller account's client.
    pub fn new(api: AwsSellerApi) -> Self {
        Self { api }
    }
}

#[async_trait]
impl MarketplaceAdapter for AwsMarketplaceAdapter {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::Aws
    }

    async fn fetch_status(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<Option<MarketplaceStatus>, MarketplaceApiError> {
        let Some(agreement_id) = &purchase.external_entitlement_id else {
            return Ok(None);
        };
        let Some(agreement) = self.api.describe_agreement(agreement_id).await? else {
            return Ok(None);
        };
        Ok(
            aws_agreement_status(&agreement.status).map(|status| MarketplaceStatus {
                status,
                facts: aws_agreement_facts(&agreement),
            }),
        )
    }

    /// One record per report, stamped where the report is filed: AWS bills the
    /// first record of a license and dimension in each hour and refuses any other
    /// as a `DuplicateRecord`; a retry is the identical record.
    async fn report_usage(
        &self,
        purchase: &MarketplacePurchase,
        record: &MarketplaceUsageRecord,
    ) -> MarketplaceUsageResult {
        let Some(customer) = &purchase.external_customer_id else {
            return MarketplaceUsageResult::rejected(
                "The buyer's AWS account ID is not known.",
                false,
            );
        };
        let results = match self
            .api
            .batch_meter_usage(&[AwsUsageRecord {
                customer_aws_account_id: customer.clone(),
                license_arn: purchase.external_subscription_id.clone(),
                dimension: MARKETPLACE_USAGE_DIMENSION.to_string(),
                quantity: record.quantity,
                timestamp: filing_time(record.period_end),
            }])
            .await
        {
            Ok(results) => results,
            Err(err) => return MarketplaceUsageResult::failed(err),
        };
        let Some(result) = results
            .into_iter()
            .next()
            .filter(|result| result.status != "Unprocessed")
        else {
            return MarketplaceUsageResult::retry("AWS did not process the record.");
        };
        match result.status.as_str() {
            "Success" => MarketplaceUsageResult::accepted(result.metering_record_id),
            // A different record AWS has already metered for this license and
            // dimension in this hour: AWS bills that one, and this one is lost.
            "DuplicateRecord" => MarketplaceUsageResult::rejected(
                "AWS already billed another record for this license in this hour (DuplicateRecord).",
                false,
            ),
            "CustomerNotSubscribed" => MarketplaceUsageResult::rejected(
                "AWS says the buyer is not subscribed any more.",
                true,
            ),
            other => MarketplaceUsageResult::rejected(format!("AWS refused the record: {other}"), false),
        }
    }
}

/// What an agreement says of the purchase (`AwsMarketplaceAdapter.toFacts`).
fn aws_agreement_facts(agreement: &AwsAgreement) -> MarketplacePurchaseFacts {
    MarketplacePurchaseFacts {
        external_state: Some(agreement.status.clone()),
        external_offer_id: agreement.offer_id.clone(),
        ..MarketplacePurchaseFacts::default()
    }
}

// ============================================================================
// Microsoft Marketplace (`AzureMarketplaceAdapter`)
// ============================================================================

/// A SaaS subscription's status in OneUptime's words (`AzureSubscriptionStatus.toStatus`).
pub fn azure_subscription_status(status: &str) -> Option<PurchaseStatus> {
    match status.trim() {
        "PendingFulfillmentStart" => Some(PurchaseStatus::Pending),
        "Subscribed" => Some(PurchaseStatus::Active),
        "Suspended" => Some(PurchaseStatus::Suspended),
        "Unsubscribed" => Some(PurchaseStatus::Cancelled),
        _ => None,
    }
}

/// What a SaaS subscription says of the purchase (`AzureSubscriptionStatus.toFacts`).
pub fn azure_subscription_facts(subscription: &AzureSaasSubscription) -> MarketplacePurchaseFacts {
    let beneficiary = &subscription.beneficiary;
    let purchaser = &subscription.purchaser;
    MarketplacePurchaseFacts {
        external_customer_id: beneficiary
            .tenant_id
            .clone()
            .or_else(|| purchaser.tenant_id.clone()),
        external_offer_id: subscription.offer_id.clone(),
        external_plan_id: subscription.plan_id.clone(),
        // A count of seats, as Microsoft gives it: far inside i32.
        quantity: subscription.quantity.map(|quantity| quantity as i32),
        purchaser_email: purchaser
            .email_id
            .clone()
            .or_else(|| beneficiary.email_id.clone()),
        is_free_trial: Some(subscription.is_free_trial),
        external_state: Some(subscription.status.clone()),
        details: Some(json!({
            "name": subscription.name,
            "offerId": subscription.offer_id,
            "planId": subscription.plan_id,
            "quantity": subscription.quantity,
            "status": subscription.status,
            "beneficiaryEmail": beneficiary.email_id,
            "beneficiaryTenantId": beneficiary.tenant_id,
            "purchaserEmail": purchaser.email_id,
            "purchaserTenantId": purchaser.tenant_id,
            "isFreeTrial": subscription.is_free_trial,
            "isTest": subscription.is_test,
            "termStartDate": subscription.term_start_date,
            "termEndDate": subscription.term_end_date,
            "termUnit": subscription.term_unit,
            "autoRenew": subscription.auto_renew,
        })),
        ..MarketplacePurchaseFacts::default()
    }
}

/// Microsoft Marketplace, SaaS sold through Microsoft: a purchase is a SaaS
/// subscription, metered with one event per hour per dimension
/// (`AzureMarketplaceAdapter`).
#[derive(Debug)]
pub struct AzureMarketplaceAdapter {
    api: AzureSaasApi,
}

impl AzureMarketplaceAdapter {
    /// The adapter, with the fulfillment app's client.
    pub fn new(api: AzureSaasApi) -> Self {
        Self { api }
    }
}

#[async_trait]
impl MarketplaceAdapter for AzureMarketplaceAdapter {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::Azure
    }

    async fn fetch_status(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<Option<MarketplaceStatus>, MarketplaceApiError> {
        let Some(subscription) = self
            .api
            .get_subscription(&purchase.external_subscription_id)
            .await?
        else {
            return Ok(None);
        };
        Ok(
            azure_subscription_status(&subscription.status).map(|status| MarketplaceStatus {
                status,
                facts: azure_subscription_facts(&subscription),
            }),
        )
    }

    /// One event per report, in the hour the report is filed in: Microsoft
    /// answers a second for that hour `Duplicate`, so a retry is counted once.
    async fn report_usage(
        &self,
        purchase: &MarketplacePurchase,
        record: &MarketplaceUsageRecord,
    ) -> MarketplaceUsageResult {
        let Some(plan_id) = &purchase.external_plan_id else {
            return MarketplaceUsageResult::retry("The subscription's plan is not known yet.");
        };
        let results = match self
            .api
            .report_usage_events(&[AzureSaasUsageEvent {
                resource_id: purchase.external_subscription_id.clone(),
                quantity: record.quantity,
                dimension: MARKETPLACE_USAGE_DIMENSION.to_string(),
                effective_start_time: marketplace_usage_hour(record.period_end),
                plan_id: plan_id.clone(),
            }])
            .await
        {
            Ok(results) => results,
            Err(err) => return MarketplaceUsageResult::failed(err),
        };
        let Some(result) = results.into_iter().next() else {
            return MarketplaceUsageResult::retry("Microsoft returned no result.");
        };
        let code = result
            .error_code
            .as_deref()
            .map(|code| format!(" ({code})"))
            .unwrap_or_default();
        match result.status.as_str() {
            "Accepted" => MarketplaceUsageResult::accepted(result.usage_event_id.clone()),
            "Duplicate" => azure_duplicate(&result, record),
            "ResourceNotActive" => MarketplaceUsageResult::rejected(
                "Microsoft says the subscription is not active.",
                true,
            ),
            "Error" => MarketplaceUsageResult::retry(format!(
                "Microsoft could not record the event{code}."
            )),
            other => MarketplaceUsageResult::rejected(
                format!("Microsoft refused the event: {other}{code}"),
                false,
            ),
        }
    }
}

/// Microsoft keeps one event per subscription, dimension and hour, and answers any
/// other for that hour `Duplicate` with the event it kept (`readDuplicate`): the same
/// quantity is this report sent again; another, a different report in the hour,
/// billed instead of this one.
fn azure_duplicate(
    result: &AzureSaasUsageEventResult,
    record: &MarketplaceUsageRecord,
) -> MarketplaceUsageResult {
    let kept = result.accepted_event.as_ref();
    if let Some(quantity) = kept
        .and_then(|kept| kept.quantity)
        .filter(|quantity| (quantity - record.quantity as f64).abs() > 1e-6)
    {
        let event = kept
            .and_then(|kept| kept.usage_event_id.as_deref())
            .map(|id| format!(", event {id}"))
            .unwrap_or_default();
        return MarketplaceUsageResult::rejected(
            format!("Microsoft already has another usage event for this hour ({quantity} units{event})."),
            false,
        );
    }
    MarketplaceUsageResult::accepted(
        kept.and_then(|kept| kept.usage_event_id.clone())
            .or_else(|| result.usage_event_id.clone()),
    )
}

// ============================================================================
// Vercel Marketplace (`VercelMarketplaceAdapter`)
// ============================================================================

/// Vercel Marketplace: a report is accepted as soon as it is written - the running
/// totals and the invoices Vercel is sent are made from the reports - and nothing
/// on Vercel's side is read back (`VercelMarketplaceAdapter`).
#[derive(Debug, Default)]
pub struct VercelMarketplaceAdapter;

#[async_trait]
impl MarketplaceAdapter for VercelMarketplaceAdapter {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::Vercel
    }

    async fn fetch_status(
        &self,
        _purchase: &MarketplacePurchase,
    ) -> Result<Option<MarketplaceStatus>, MarketplaceApiError> {
        Ok(None)
    }

    async fn report_usage(
        &self,
        _purchase: &MarketplacePurchase,
        record: &MarketplaceUsageRecord,
    ) -> MarketplaceUsageResult {
        MarketplaceUsageResult::accepted(Some(record.report_id.to_string()))
    }
}

// ============================================================================
// One adapter per marketplace this server sells through (`MarketplaceAdapters`)
// ============================================================================

/// The adapters of the marketplaces this server is set up for: one each, made
/// once, as each holds an API client that caches its token.
#[derive(Debug, Default)]
pub struct CloudMarketplaceAdapters {
    pub aws: Option<AwsMarketplaceAdapter>,
    pub azure: Option<AzureMarketplaceAdapter>,
    pub vercel: Option<VercelMarketplaceAdapter>,
}

impl CloudMarketplaceAdapters {
    /// The adapters `settings` allow.
    pub fn from_settings(settings: &CloudMarketplaceSettings) -> Self {
        let http = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
        Self {
            aws: settings.aws.as_ref().map(|(key, secret)| {
                AwsMarketplaceAdapter::new(AwsSellerApi::new(http.clone(), key, secret))
            }),
            azure: settings.azure.as_ref().map(|(tenant, client, secret)| {
                AzureMarketplaceAdapter::new(AzureSaasApi::new(
                    http.clone(),
                    tenant,
                    client,
                    secret,
                ))
            }),
            vercel: settings.vercel.then_some(VercelMarketplaceAdapter),
        }
    }

    /// The marketplace's adapter, `None` when this server is not set up for it.
    pub fn get(&self, marketplace: CloudMarketplaceKind) -> Option<&dyn MarketplaceAdapter> {
        match marketplace {
            CloudMarketplaceKind::Aws => self.aws.as_ref().map(|a| a as &dyn MarketplaceAdapter),
            CloudMarketplaceKind::Azure => {
                self.azure.as_ref().map(|a| a as &dyn MarketplaceAdapter)
            }
            // Not reported to yet: its settings are retired until it is (#14512).
            CloudMarketplaceKind::GoogleCloud => None,
            CloudMarketplaceKind::Vercel => {
                self.vercel.as_ref().map(|a| a as &dyn MarketplaceAdapter)
            }
        }
    }
}
