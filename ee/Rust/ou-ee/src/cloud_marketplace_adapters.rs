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
    marketplace_http_client, GoogleCloudEntitlement, GoogleCloudMarketplaceApi,
    GoogleCloudServiceControlError, GoogleCloudUsageOperation, GoogleServiceAccountKey,
    MarketplaceApiError, GOOGLE_CLOUD_RETRYABLE_CHECK_CODES, GOOGLE_CLOUD_RETRYABLE_STATUS_CODES,
    MARKETPLACE_HTTP_TIMEOUT,
};
use crate::server::is_billing_enabled;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use serde_json::{json, Value};
use std::collections::BTreeMap;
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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

/// Why a marketplace did not make a purchase active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationRefusal {
    /// It will not have the purchase yet, in words the buyer can act on, carrying nothing
    /// secret: shown on the purchase page as written (`MarketplaceActivationError`).
    Refused(&'static str),
    /// It could not be asked.
    Unreachable(MarketplaceApiError),
}

impl From<MarketplaceApiError> for ActivationRefusal {
    fn from(err: MarketplaceApiError) -> Self {
        Self::Unreachable(err)
    }
}

/// AWS has not finished setting the purchase up.
const AWS_STILL_SETTING_UP: &str =
    "AWS is still setting up your subscription. Wait a minute, then reload this page.";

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

    /// The buyer has chosen the project the purchase pays for: makes the purchase active
    /// on the marketplace (`activate`) - Microsoft: activate the subscription, which is
    /// when it starts billing; Google Cloud: approve the account and its orders; AWS:
    /// confirm the agreement is active - and answers what the marketplace says of it.
    async fn activate(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<MarketplaceStatus, ActivationRefusal>;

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
    aws: Option<AwsMarketplaceSettings>,
    azure: Option<(String, String, String)>,
    google_cloud: Option<GoogleCloudMarketplaceSettings>,
    vercel: bool,
}

/// The AWS Marketplace product's settings: the seller account's keys and the product's code.
#[derive(Clone)]
struct AwsMarketplaceSettings {
    access_key_id: String,
    secret_access_key: String,
    product_code: String,
}

/// The Google Cloud Marketplace product's settings.
#[derive(Debug, Clone)]
struct GoogleCloudMarketplaceSettings {
    provider_id: String,
    key: GoogleServiceAccountKey,
    service_name: String,
    usage_metric: String,
}

/// Never prints a key or a secret.
impl fmt::Debug for CloudMarketplaceSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudMarketplaceSettings")
            .field("aws", &self.aws.is_some())
            .field("azure", &self.azure.is_some())
            .field("google_cloud", &self.google_cloud.is_some())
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
            (Some(access_key_id), Some(secret_access_key), Some(product_code), Some(_)) => {
                Some(AwsMarketplaceSettings {
                    access_key_id,
                    secret_access_key,
                    product_code,
                })
            }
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
        let google_cloud = match (
            read("GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID"),
            read("GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY")
                .and_then(|key| GoogleServiceAccountKey::parse(&key)),
            read("GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME"),
            read("GOOGLE_CLOUD_MARKETPLACE_USAGE_METRIC"),
            read("GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL"),
        ) {
            (Some(provider_id), Some(key), Some(service_name), Some(usage_metric), Some(_)) => {
                Some(GoogleCloudMarketplaceSettings {
                    provider_id,
                    key,
                    service_name,
                    usage_metric,
                })
            }
            _ => None,
        };
        Self {
            aws,
            azure,
            google_cloud,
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
    product_code: Option<String>,
}

impl AwsMarketplaceAdapter {
    /// The adapter, with the seller account's client.
    pub fn new(api: AwsSellerApi) -> Self {
        Self {
            api,
            product_code: None,
        }
    }

    /// The same adapter, for the SaaS product whose code is `product_code`
    /// (`AWS_MARKETPLACE_PRODUCT_CODE`): an event about another product is left alone.
    #[must_use]
    pub fn with_product_code(mut self, product_code: impl Into<String>) -> Self {
        self.product_code = Some(product_code.into());
        self
    }

    /// The seller account's client (`getApi`).
    pub fn api(&self) -> &AwsSellerApi {
        &self.api
    }

    /// The product's code, when this server was given one.
    pub fn product_code(&self) -> Option<&str> {
        self.product_code.as_deref()
    }
}

#[async_trait]
impl MarketplaceAdapter for AwsMarketplaceAdapter {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::Aws
    }

    /// The agreement must be active: AWS activates a purchase itself, and says so in the
    /// agreement it is read back by.
    async fn activate(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<MarketplaceStatus, ActivationRefusal> {
        let Some(agreement_id) = &purchase.external_entitlement_id else {
            return Err(ActivationRefusal::Refused(AWS_STILL_SETTING_UP));
        };
        let Some(agreement) = self.api.describe_agreement(agreement_id).await? else {
            return Err(ActivationRefusal::Refused(AWS_STILL_SETTING_UP));
        };
        if aws_agreement_status(&agreement.status) != Some(PurchaseStatus::Active) {
            return Err(ActivationRefusal::Refused(
                "This AWS Marketplace subscription is no longer active. Subscribe to OneUptime on AWS Marketplace again to continue.",
            ));
        }
        Ok(MarketplaceStatus {
            status: PurchaseStatus::Active,
            facts: aws_agreement_facts(&agreement),
        })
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

    /// The fulfillment app's client (`getApi`).
    pub fn api(&self) -> &AzureSaasApi {
        &self.api
    }
}

#[async_trait]
impl MarketplaceAdapter for AzureMarketplaceAdapter {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::Azure
    }

    /// A subscription waiting for its buyer to set it up is activated: Microsoft starts
    /// billing it then. One Microsoft suspended or cancelled is refused, saying why.
    async fn activate(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<MarketplaceStatus, ActivationRefusal> {
        let Some(current) = self
            .api
            .get_subscription(&purchase.external_subscription_id)
            .await?
        else {
            return Err(ActivationRefusal::Refused(
                "Microsoft no longer has this purchase. Open OneUptime from the Azure portal and select Configure account again.",
            ));
        };
        match azure_subscription_status(&current.status) {
            Some(PurchaseStatus::Suspended) => Err(ActivationRefusal::Refused(
                "Microsoft has suspended this subscription, usually because a payment did not go through. Resolve it in the Azure portal, then try again.",
            )),
            Some(PurchaseStatus::Cancelled) => Err(ActivationRefusal::Refused(
                "This subscription has been cancelled. Buy OneUptime again on Microsoft Marketplace to continue.",
            )),
            status => {
                if status == Some(PurchaseStatus::Pending) {
                    self.api
                        .activate(&current.id, current.plan_id.as_deref(), current.quantity)
                        .await?;
                }
                let mut facts = azure_subscription_facts(&current);
                facts.external_state = Some("Subscribed".to_string());
                Ok(MarketplaceStatus {
                    status: PurchaseStatus::Active,
                    facts,
                })
            }
        }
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
// Google Cloud Marketplace (`GoogleCloudMarketplaceAdapter`)
// ============================================================================

/// Service Control's refusals that mean the buyer can no longer be billed
/// (`INACTIVE_CONSUMER_CODES`).
const GOOGLE_INACTIVE_CONSUMER_CODES: [&str; 5] = [
    "SERVICE_NOT_ACTIVATED",
    "BILLING_DISABLED",
    "PROJECT_DELETED",
    "PROJECT_INVALID",
    "CONSUMER_INVALID",
];

/// An entitlement's state in OneUptime's words (`GoogleCloudEntitlementState.toStatus`):
/// one waiting for approval is not billed yet; one pending a cancellation or a plan
/// change is still in force until the change lands.
pub fn google_entitlement_status(state: &str) -> Option<PurchaseStatus> {
    match state {
        "ENTITLEMENT_ACTIVATION_REQUESTED" => Some(PurchaseStatus::Pending),
        "ENTITLEMENT_ACTIVE"
        | "ENTITLEMENT_PENDING_CANCELLATION"
        | "ENTITLEMENT_PENDING_PLAN_CHANGE"
        | "ENTITLEMENT_PENDING_PLAN_CHANGE_APPROVAL" => Some(PurchaseStatus::Active),
        "ENTITLEMENT_SUSPENDED" => Some(PurchaseStatus::Suspended),
        "ENTITLEMENT_CANCELLED" => Some(PurchaseStatus::Cancelled),
        _ => None,
    }
}

/// Whether an entitlement is an order of the product whose service is `service_name`
/// (`isForProduct`). Google names an order's product by that service name, or by the
/// product ID it begins with; an order naming no product, or a server with no service
/// name, has nothing to tell it by, and the order is taken as this product's.
pub fn is_google_entitlement_for(entitlement: &GoogleCloudEntitlement, service_name: &str) -> bool {
    let (Some(product), false) = (&entitlement.product, service_name.is_empty()) else {
        return true;
    };
    let product = product.to_lowercase();
    let service = service_name.to_lowercase();
    product == service || Some(product.as_str()) == service.split('.').next()
}

/// The entitlement that bills an account (`pickCurrent`): the newest one in force;
/// failing that, the newest waiting for approval; failing that, the newest of all. One
/// account normally has one at a time; a buyer who cancels and buys again has an old,
/// cancelled one beside the new one.
pub fn current_google_entitlement(
    entitlements: Vec<GoogleCloudEntitlement>,
) -> Option<GoogleCloudEntitlement> {
    let mut newest_first = entitlements;
    newest_first.sort_by(|a, b| b.create_time.cmp(&a.create_time));
    let is = |status: PurchaseStatus| {
        newest_first
            .iter()
            .position(|entitlement| google_entitlement_status(&entitlement.state) == Some(status))
    };
    let index = is(PurchaseStatus::Active)
        .or_else(|| is(PurchaseStatus::Pending))
        .unwrap_or(0);
    newest_first.into_iter().nth(index)
}

/// What an entitlement says of the purchase (`GoogleCloudEntitlementState.toFacts`).
pub fn google_entitlement_facts(entitlement: &GoogleCloudEntitlement) -> MarketplacePurchaseFacts {
    MarketplacePurchaseFacts {
        external_customer_id: Some(entitlement.account_id.clone()),
        external_entitlement_id: Some(entitlement.id.clone()),
        external_plan_id: entitlement.plan.clone(),
        external_offer_id: entitlement.product.clone(),
        usage_reporting_id: entitlement.usage_reporting_id.clone(),
        external_state: Some(entitlement.state.clone()),
        details: Some(json!({
            "entitlement": entitlement.name,
            "plan": entitlement.plan,
            "newPendingPlan": entitlement.new_pending_plan,
            "product": entitlement.product,
            "state": entitlement.state,
            "updateTime": entitlement.update_time,
        })),
        ..MarketplacePurchaseFacts::default()
    }
}

fn describe_google_errors(errors: &[GoogleCloudServiceControlError]) -> String {
    errors
        .iter()
        .map(|error| {
            if error.detail.is_empty() {
                error.code.clone()
            } else {
                format!("{}: {}", error.code, error.detail)
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Google Cloud Marketplace, integrated SaaS: a purchase is the buyer's procurement
/// account, billed through its entitlement - order - in force, metered with Service
/// Control (`GoogleCloudMarketplaceAdapter`). The account also holds the buyer's orders
/// of the provider's other products (OneUptime Enterprise's Kubernetes app), which
/// Google bills on its own: only this product's orders are read.
#[derive(Debug)]
pub struct GoogleCloudMarketplaceAdapter {
    api: GoogleCloudMarketplaceApi,
    service_name: String,
    usage_metric: String,
}

impl GoogleCloudMarketplaceAdapter {
    /// The adapter: the linked service account's client, the product's Service Control
    /// service and the full name of its usage metric.
    pub fn new(
        api: GoogleCloudMarketplaceApi,
        service_name: impl Into<String>,
        usage_metric: impl Into<String>,
    ) -> Self {
        Self {
            api,
            service_name: service_name.into(),
            usage_metric: usage_metric.into(),
        }
    }

    /// The linked service account's client (`getApi`).
    pub fn api(&self) -> &GoogleCloudMarketplaceApi {
        &self.api
    }

    /// The product's Service Control service, which names its orders.
    pub fn service_name(&self) -> &str {
        &self.service_name
    }

    /// The account's orders of this product, leaving out its other products'
    /// (`listProductEntitlements`).
    async fn product_entitlements(
        &self,
        account_id: &str,
    ) -> Result<Vec<GoogleCloudEntitlement>, MarketplaceApiError> {
        let mut entitlements = self.api.list_entitlements(account_id, Utc::now()).await?;
        entitlements
            .retain(|entitlement| is_google_entitlement_for(entitlement, &self.service_name));
        Ok(entitlements)
    }

    /// Approves an entitlement waiting for it (`approveEntitlement`). Google refuses one
    /// that is not waiting any more with a 400: approved meanwhile, it needs nothing.
    pub(crate) async fn approve_entitlement(
        &self,
        entitlement_id: &str,
    ) -> Result<(), MarketplaceApiError> {
        let Err(err) = self
            .api
            .approve_entitlement(entitlement_id, Utc::now())
            .await
        else {
            return Ok(());
        };
        if err.status != Some(400) {
            return Err(err);
        }
        let entitlement = self.api.get_entitlement(entitlement_id, Utc::now()).await?;
        match entitlement {
            Some(entitlement) if entitlement.state != "ENTITLEMENT_ACTIVATION_REQUESTED" => Ok(()),
            _ => Err(err),
        }
    }

    /// The check, then the report, of one operation: `Err` when a call did not succeed.
    async fn check_and_report(
        &self,
        operation: &GoogleCloudUsageOperation,
        report_id: Uuid,
    ) -> Result<MarketplaceUsageResult, MarketplaceApiError> {
        let refused = self.api.check_usage(operation, Utc::now()).await?;
        if !refused.is_empty() {
            let detail = describe_google_errors(&refused);
            if refused
                .iter()
                .all(|error| GOOGLE_CLOUD_RETRYABLE_CHECK_CODES.contains(&error.code.as_str()))
            {
                return Ok(MarketplaceUsageResult::retry(detail));
            }
            let is_inactive = refused
                .iter()
                .any(|error| GOOGLE_INACTIVE_CONSUMER_CODES.contains(&error.code.as_str()));
            return Ok(MarketplaceUsageResult::rejected(detail, is_inactive));
        }
        let refused = self.api.report_usage(operation, Utc::now()).await?;
        if !refused.is_empty() {
            let detail = describe_google_errors(&refused);
            if refused
                .iter()
                .all(|error| GOOGLE_CLOUD_RETRYABLE_STATUS_CODES.contains(&error.code.as_str()))
            {
                return Ok(MarketplaceUsageResult::retry(detail));
            }
            return Ok(MarketplaceUsageResult::rejected(detail, false));
        }
        Ok(MarketplaceUsageResult::accepted(Some(
            report_id.to_string(),
        )))
    }
}

#[async_trait]
impl MarketplaceAdapter for GoogleCloudMarketplaceAdapter {
    fn marketplace(&self) -> CloudMarketplaceKind {
        CloudMarketplaceKind::GoogleCloud
    }

    /// The account's sign-up is approved, and every order of this product waiting for
    /// approval with it: approval is what activates an order, and Google confirms with
    /// `ENTITLEMENT_ACTIVE`. The order in force then bills the purchase.
    async fn activate(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<MarketplaceStatus, ActivationRefusal> {
        let account_id = &purchase.external_subscription_id;
        let Some(account) = self.api.get_account(account_id, Utc::now()).await? else {
            return Err(ActivationRefusal::Refused(
                "Google Cloud no longer has this purchase. Open OneUptime from Google Cloud Marketplace again.",
            ));
        };
        if account.approvals.get("signup").map(String::as_str) != Some("APPROVED") {
            self.api.approve_account(account_id, Utc::now()).await?;
        }
        let mut entitlements = self.product_entitlements(account_id).await?;
        for entitlement in &mut entitlements {
            if entitlement.state == "ENTITLEMENT_ACTIVATION_REQUESTED" {
                self.approve_entitlement(&entitlement.id).await?;
                entitlement.state = "ENTITLEMENT_ACTIVE".to_string();
            }
        }
        let Some(current) = current_google_entitlement(entitlements) else {
            return Err(ActivationRefusal::Refused(
                "Google Cloud has not finished creating your order yet. Wait a minute, then reload this page.",
            ));
        };
        if google_entitlement_status(&current.state) != Some(PurchaseStatus::Active) {
            return Err(ActivationRefusal::Refused(
                "This Google Cloud Marketplace order is no longer active. Buy OneUptime again on Google Cloud Marketplace to continue.",
            ));
        }
        Ok(MarketplaceStatus {
            status: PurchaseStatus::Active,
            facts: google_entitlement_facts(&current),
        })
    }

    async fn fetch_status(
        &self,
        purchase: &MarketplacePurchase,
    ) -> Result<Option<MarketplaceStatus>, MarketplaceApiError> {
        let entitlements = self
            .product_entitlements(&purchase.external_subscription_id)
            .await?;
        Ok(
            current_google_entitlement(entitlements).and_then(|entitlement| {
                google_entitlement_status(&entitlement.state).map(|status| MarketplaceStatus {
                    status,
                    facts: google_entitlement_facts(&entitlement),
                })
            }),
        )
    }

    /// One operation per report, under the report's own ID: the same on every retry,
    /// so Service Control counts it once, whatever its hour.
    async fn report_usage(
        &self,
        purchase: &MarketplacePurchase,
        record: &MarketplaceUsageRecord,
    ) -> MarketplaceUsageResult {
        let Some(consumer_id) = &purchase.usage_reporting_id else {
            // Filled in from the entitlement by the next event or the daily read-back.
            return MarketplaceUsageResult::retry(
                "The entitlement's usage reporting ID is not known yet.",
            );
        };
        let operation = GoogleCloudUsageOperation {
            operation_id: record.report_id.to_string(),
            operation_name: "OneUptime usage".to_string(),
            consumer_id: consumer_id.clone(),
            start_time: record.period_start,
            end_time: record.period_end,
            metric_name: self.usage_metric.clone(),
            quantity: record.quantity,
            labels: Some(BTreeMap::from([(
                "cloudmarketplace.googleapis.com/resource_name".to_string(),
                record.project_id.to_string(),
            )])),
        };
        self.check_and_report(&operation, record.report_id)
            .await
            .unwrap_or_else(MarketplaceUsageResult::failed)
    }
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

    /// A Vercel resource is active from the moment Vercel provisions it.
    async fn activate(
        &self,
        _purchase: &MarketplacePurchase,
    ) -> Result<MarketplaceStatus, ActivationRefusal> {
        Ok(MarketplaceStatus {
            status: PurchaseStatus::Active,
            facts: MarketplacePurchaseFacts::default(),
        })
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
    pub google_cloud: Option<GoogleCloudMarketplaceAdapter>,
    pub vercel: Option<VercelMarketplaceAdapter>,
}

impl CloudMarketplaceAdapters {
    /// The adapters `settings` allow.
    pub fn from_settings(settings: &CloudMarketplaceSettings) -> Self {
        let http = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
        Self {
            aws: settings.aws.as_ref().map(|aws| {
                AwsMarketplaceAdapter::new(AwsSellerApi::new(
                    http.clone(),
                    &aws.access_key_id,
                    &aws.secret_access_key,
                ))
                .with_product_code(&aws.product_code)
            }),
            azure: settings.azure.as_ref().map(|(tenant, client, secret)| {
                AzureMarketplaceAdapter::new(AzureSaasApi::new(
                    http.clone(),
                    tenant,
                    client,
                    secret,
                ))
            }),
            google_cloud: settings.google_cloud.as_ref().map(|google| {
                GoogleCloudMarketplaceAdapter::new(
                    GoogleCloudMarketplaceApi::new(
                        http,
                        &google.provider_id,
                        google.key.clone(),
                        Some(google.service_name.clone()),
                    ),
                    &google.service_name,
                    &google.usage_metric,
                )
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
            CloudMarketplaceKind::GoogleCloud => self
                .google_cloud
                .as_ref()
                .map(|a| a as &dyn MarketplaceAdapter),
            CloudMarketplaceKind::Vercel => {
                self.vercel.as_ref().map(|a| a as &dyn MarketplaceAdapter)
            }
        }
    }
}
