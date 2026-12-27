//! What OneUptime Cloud does with the notifications AWS, Microsoft and Google Cloud send
//! about a purchase (`ee/Server/CloudMarketplace/AWS/AwsMarketplaceInbound.ts`,
//! `Azure/AzureMarketplaceInbound.ts`, `GoogleCloud/GoogleCloudMarketplaceInbound.ts` and
//! `API/MarketplaceAPI.ts`'s `runEventHandler`).
//!
//! A notification is a nudge, never the word on a purchase: each one is acted on after
//! reading the purchase back from its marketplace - AWS's agreement (`DescribeAgreement`),
//! Microsoft's operation and subscription (the SaaS fulfillment API), Google's entitlement
//! (the Procurement API) - and what is recorded is what the marketplace has now, so a
//! replayed or reordered delivery cannot move a purchase anywhere its marketplace does not
//! have it. A purchase that ends bills what it used since its last hourly report first, and
//! one nobody has linked to a project is never Active (`MarketplacePurchases.effectiveStatus`).

use crate::cloud_marketplace_adapters::{
    aws_agreement_status, azure_subscription_facts, azure_subscription_status,
    google_entitlement_facts, google_entitlement_status, is_google_entitlement_for,
    AwsMarketplaceAdapter, AzureMarketplaceAdapter, GoogleCloudMarketplaceAdapter,
    MarketplacePurchase, MarketplacePurchaseFacts, PurchaseStatus,
};
use crate::cloud_marketplace_usage::CloudMarketplaceBilling;
use crate::marketplace::{CloudMarketplaceKind, ResolvedMarketplacePurchase};
use crate::marketplace_api::{decode_base64_leniently, iso_millis, MarketplaceApiError};
use crate::pg_marketplace::PgMarketplaceStore;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde_json::{json, Map, Value};
use std::fmt;

/// The source of AWS Marketplace's agreement and license events.
const AWS_AGREEMENT_SOURCE: &str = "aws.agreement-marketplace";

/// The actions Microsoft waits for the publisher to accept, or refuse, through the
/// operations API (`ACTIONS_NEEDING_ACKNOWLEDGEMENT`).
const ACTIONS_NEEDING_ACKNOWLEDGEMENT: [&str; 3] = ["ChangePlan", "ChangeQuantity", "Reinstate"];

/// Why a notification could not be acted on.
#[derive(Debug)]
pub(crate) enum InboundError {
    /// The marketplace's API did not answer as asked.
    Api(MarketplaceApiError),
    /// Anything else: the database, or a notification its marketplace does not stand by.
    Failed(String),
}

impl fmt::Display for InboundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Api(err) => f.write_str(&err.message),
            Self::Failed(err) => f.write_str(err),
        }
    }
}

impl From<MarketplaceApiError> for InboundError {
    fn from(err: MarketplaceApiError) -> Self {
        Self::Api(err)
    }
}

impl From<String> for InboundError {
    fn from(err: String) -> Self {
        Self::Failed(err)
    }
}

/// What the marketplace is answered once a notification's handler has run
/// (`MarketplaceAPI.runEventHandler`): 200 when it is done with; 503 when the marketplace
/// should deliver it again, as OneUptime could not reach the marketplace's API to act on it.
/// A failure a retry will not cure is logged and acknowledged, so a bad message is not
/// delivered again for hours.
pub(crate) fn answer_notification(
    description: &str,
    outcome: Result<(), InboundError>,
) -> Response {
    let received = || (StatusCode::OK, Json(json!({ "received": true }))).into_response();
    let Err(err) = outcome else {
        return received();
    };
    tracing::error!("Marketplace notification failed: {description}: {err}");
    if matches!(&err, InboundError::Api(api) if !api.is_retryable) {
        return received();
    }
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "message": "Please retry." })),
    )
        .into_response()
}

/// A notification that does not come from the marketplace (`Not authorized.`).
pub(crate) fn not_authorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "message": "Not authorized." })),
    )
        .into_response()
}

/// A body that is not the marketplace's kind of notification.
pub(crate) fn not_a_notification(message: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "message": message }))).into_response()
}

/// A string at `key` of `object`, `None` when it is missing, empty or not a string.
fn text_of(object: &Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The string `field` of the object at `key` of `object`, as Node's `read` takes it.
fn nested_text(object: &Map<String, Value>, key: &str, field: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_object)
        .and_then(|nested| text_of(nested, field))
}

// ============================================================================
// AWS Marketplace (`AwsMarketplaceInbound`)
// ============================================================================

/// An EventBridge event from the seller account ("AWS Marketplace Agreements and
/// Licenses"), as `AwsMarketplaceInbound.parseEvent` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsMarketplaceEvent {
    pub detail_type: String,
    pub source: String,
    pub agreement_id: Option<String>,
    pub previous_agreement_id: Option<String>,
    pub intent: Option<String>,
    pub license_arn: Option<String>,
    pub acceptor_account_id: Option<String>,
    pub product_code: Option<String>,
    pub offer_id: Option<String>,
}

/// An EventBridge event, read defensively: `None` for anything that is not one
/// (`parseEvent`).
pub fn parse_aws_marketplace_event(body: &Value) -> Option<AwsMarketplaceEvent> {
    let event = body.as_object()?;
    let detail_type = event.get("detail-type")?.as_str()?.to_string();
    let empty = Map::new();
    let detail = event
        .get("detail")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let read = |key: &str, field: &str| nested_text(detail, key, field);
    Some(AwsMarketplaceEvent {
        detail_type,
        source: event
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        agreement_id: read("agreement", "id"),
        previous_agreement_id: read("agreement", "previousAgreementId"),
        intent: read("agreement", "intent"),
        license_arn: read("license", "arn"),
        acceptor_account_id: read("acceptor", "accountId"),
        product_code: read("product", "code"),
        offer_id: read("offer", "id"),
    })
}

// ============================================================================
// Microsoft Marketplace (`AzureMarketplaceInbound`)
// ============================================================================

/// A connection webhook call, as `AzureMarketplaceInbound.parseWebhookBody` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureWebhookCall {
    pub operation_id: String,
    pub subscription_id: String,
    pub action: String,
    pub status: String,
}

/// The webhook's payload, read defensively, as Microsoft may add fields at any time: a call
/// only when its operation `id`, `subscriptionId` and `action` are non-empty strings
/// (`parseWebhookBody`).
pub fn parse_azure_webhook_call(body: &Value) -> Option<AzureWebhookCall> {
    let payload = body.as_object()?;
    Some(AzureWebhookCall {
        operation_id: text_of(payload, "id")?,
        subscription_id: text_of(payload, "subscriptionId")?,
        action: text_of(payload, "action")?,
        status: payload
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

// ============================================================================
// Google Cloud Marketplace (`GoogleCloudMarketplaceInbound`)
// ============================================================================

/// A marketplace event, as `GoogleCloudMarketplaceInbound.parsePushBody` reads it out of
/// its Pub/Sub push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleCloudMarketplaceEvent {
    pub event_id: String,
    pub event_type: String,
    pub provider_id: String,
    pub entitlement_id: Option<String>,
    pub account_id: Option<String>,
}

/// The Pub/Sub push envelope (`{ "message": { "data": base64(JSON) } }`) to the marketplace
/// event inside it: `None` for anything that is not one (`parsePushBody`).
pub fn parse_google_cloud_push(body: &Value) -> Option<GoogleCloudMarketplaceEvent> {
    let data = body.get("message")?.get("data")?.as_str()?;
    let event: Value = serde_json::from_slice(&decode_base64_leniently(data)).ok()?;
    let event = event.as_object()?;
    let field = |key: &str| {
        event
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Some(GoogleCloudMarketplaceEvent {
        event_id: field("eventId"),
        event_type: field("eventType"),
        provider_id: field("providerId"),
        entitlement_id: nested_text(event, "entitlement", "id"),
        account_id: nested_text(event, "account", "id"),
    })
}

// ============================================================================
// Acting on a notification
// ============================================================================

/// What a notification is acted on with: the purchases, and the billing that bills an
/// ending purchase's last usage.
pub(crate) struct MarketplaceInbound<'a> {
    pub store: &'a PgMarketplaceStore,
    pub billing: CloudMarketplaceBilling<'a>,
}

impl MarketplaceInbound<'_> {
    /// Writes down where the marketplace says the purchase stands (`recordPurchase`).
    async fn record(
        &self,
        marketplace: CloudMarketplaceKind,
        external_subscription_id: &str,
        facts: MarketplacePurchaseFacts,
        status: Option<PurchaseStatus>,
    ) -> Result<(), InboundError> {
        let purchase = ResolvedMarketplacePurchase {
            external_subscription_id: external_subscription_id.to_string(),
            facts,
            status,
        };
        self.store.record_purchase(marketplace, &purchase).await?;
        Ok(())
    }

    /// The purchase has ended (`endPurchase`, and the end of `handleEnded`): what it used
    /// since its last hourly report is billed first, then it is Cancelled, and so is the
    /// project it paid for. The project and its data are left alone.
    async fn end(
        &self,
        purchase: &MarketplacePurchase,
        external_state: &str,
    ) -> Result<(), InboundError> {
        if purchase.status != Some(PurchaseStatus::Cancelled) {
            self.billing.report_final_usage(purchase).await;
        }
        let facts = MarketplacePurchaseFacts {
            external_state: Some(external_state.to_string()),
            ..MarketplacePurchaseFacts::default()
        };
        self.billing
            .update_purchase(purchase, &facts, Some(PurchaseStatus::Cancelled))
            .await?;
        Ok(())
    }

    /// One AWS EventBridge event (`AwsMarketplaceInbound.handleEvent`). The shared secret
    /// proves it came through the seller's API destination; the agreement's own status, read
    /// with `DescribeAgreement`, decides whether a project is billed or stops being served.
    pub(crate) async fn handle_aws_event(
        &self,
        aws: &AwsMarketplaceAdapter,
        event: &AwsMarketplaceEvent,
    ) -> Result<(), InboundError> {
        if event.source != AWS_AGREEMENT_SOURCE {
            return Ok(());
        }
        let kind = event.detail_type.as_str();
        if kind.starts_with("License Updated") {
            self.aws_license_updated(aws, event).await
        } else if kind.starts_with("License Deprovisioned") {
            self.aws_ended(aws, event, true).await
        } else if kind.starts_with("Purchase Agreement Ended") {
            self.aws_ended(aws, event, false).await
        } else if kind.starts_with("Purchase Agreement Created") {
            self.aws_agreement_created(event).await
        } else {
            if kind.starts_with("Purchase Agreement Advisory") {
                // AWS suspects the buyer's account (closed, compromised, fraud) and asks the
                // seller to look. A person decides; nothing changes on its own.
                tracing::warn!(
                    "AWS Marketplace {kind} for agreement {} (buyer {}).",
                    event.agreement_id.as_deref().unwrap_or("(unknown)"),
                    event.acceptor_account_id.as_deref().unwrap_or("(unknown)")
                );
            }
            Ok(())
        }
    }

    /// The buyer's license is live, or changed (`handleLicenseUpdated`). The purchase is
    /// recorded - a buyer who has not reached the fulfillment page yet finds it there - and,
    /// once linked to a project, follows the agreement's status as AWS has it.
    async fn aws_license_updated(
        &self,
        aws: &AwsMarketplaceAdapter,
        event: &AwsMarketplaceEvent,
    ) -> Result<(), InboundError> {
        let (Some(license_arn), Some(agreement_id)) = (&event.license_arn, &event.agreement_id)
        else {
            return Ok(());
        };
        let is_another_product = aws
            .product_code()
            .zip(event.product_code.as_deref())
            .is_some_and(|(ours, theirs)| ours != theirs);
        if is_another_product {
            return Ok(());
        }
        let agreement = aws.api().describe_agreement(agreement_id).await?;
        let status = agreement
            .as_ref()
            .and_then(|agreement| aws_agreement_status(&agreement.status));
        let marketplace = CloudMarketplaceKind::Aws;
        // A renewal or an upgrade grants a new license under a new agreement: the purchase
        // the new agreement continues (`aws_agreement_created`) carries on under the license.
        if self
            .store
            .find_purchase(marketplace, license_arn)
            .await?
            .is_none()
        {
            if let Some(renewed) = self
                .store
                .find_purchase_by_entitlement_id(marketplace, agreement_id)
                .await?
            {
                self.store
                    .set_external_subscription_id(renewed.id, license_arn)
                    .await?;
            }
        }
        let facts = MarketplacePurchaseFacts {
            external_entitlement_id: Some(agreement_id.clone()),
            external_customer_id: event.acceptor_account_id.clone(),
            external_offer_id: event.offer_id.clone(),
            external_state: agreement.map(|agreement| agreement.status),
            details: Some(json!({
                "agreementId": agreement_id,
                "offerId": event.offer_id,
                "productCode": event.product_code,
                "licenseUpdatedAt": iso_millis(Utc::now()),
            })),
            ..MarketplacePurchaseFacts::default()
        };
        // A purchase nobody has linked to a project yet stays Pending until the buyer
        // reaches the fulfillment page.
        self.record(marketplace, license_arn, facts, status).await
    }

    /// A renewal, or a replacement, makes a new agreement that continues an old one
    /// (`handleAgreementCreated`): the purchase billed through the old agreement follows the
    /// new one, whose license arrives with its License Updated event.
    async fn aws_agreement_created(&self, event: &AwsMarketplaceEvent) -> Result<(), InboundError> {
        let (Some(previous), Some(agreement_id)) =
            (&event.previous_agreement_id, &event.agreement_id)
        else {
            return Ok(());
        };
        let Some(purchase) = self
            .store
            .find_purchase_by_entitlement_id(CloudMarketplaceKind::Aws, previous)
            .await?
        else {
            return Ok(());
        };
        // If License Updated for the new agreement arrived before Purchase Agreement Created,
        // fold that unlinked placeholder row onto the existing purchase atomically so metering
        // switches to the new license ARN without leaving an orphan row.
        if self
            .store
            .adopt_unlinked_aws_renewal(purchase.id, agreement_id)
            .await?
        {
            return Ok(());
        }
        let facts = MarketplacePurchaseFacts {
            external_entitlement_id: Some(agreement_id.clone()),
            ..MarketplacePurchaseFacts::default()
        };
        self.billing
            .update_purchase(&purchase, &facts, None)
            .await?;
        Ok(())
    }

    /// The license was deprovisioned, or the agreement ended (`handleEnded`). Ended means
    /// ended only when AWS says so of the agreement: a superseded or renewed one carries on
    /// under its successor. AWS takes the last hour's usage for an hour after it
    /// deprovisions a license, so it is billed before the purchase is cancelled.
    async fn aws_ended(
        &self,
        aws: &AwsMarketplaceAdapter,
        event: &AwsMarketplaceEvent,
        by_license: bool,
    ) -> Result<(), InboundError> {
        let marketplace = CloudMarketplaceKind::Aws;
        let purchase = match (by_license, &event.license_arn, &event.agreement_id) {
            (true, Some(license_arn), _) => {
                self.store.find_purchase(marketplace, license_arn).await?
            }
            (false, _, Some(agreement_id)) => {
                self.store
                    .find_purchase_by_entitlement_id(marketplace, agreement_id)
                    .await?
            }
            _ => None,
        };
        let Some(purchase) =
            purchase.filter(|purchase| purchase.status != Some(PurchaseStatus::Cancelled))
        else {
            return Ok(());
        };
        if let Some(agreement_id) = purchase
            .external_entitlement_id
            .as_ref()
            .or(event.agreement_id.as_ref())
        {
            let agreement = aws.api().describe_agreement(agreement_id).await?;
            if let Some(agreement) = agreement.filter(|agreement| {
                aws_agreement_status(&agreement.status) != Some(PurchaseStatus::Cancelled)
            }) {
                tracing::info!(
                    "AWS Marketplace {} for {}, but agreement {agreement_id} is {}. Nothing changed.",
                    event.detail_type,
                    purchase.id,
                    agreement.status
                );
                return Ok(());
            }
        }
        self.end(&purchase, &event.detail_type).await
    }

    /// One Microsoft connection webhook call (`AzureMarketplaceInbound.handleWebhook`), its
    /// bearer token already checked. The operation is read back first, as Microsoft requires,
    /// and the subscription after it: what is recorded is what Microsoft's API says. Plan and
    /// quantity changes, and reinstatement after a suspension, are accepted: every plan bills
    /// the same usage units at the same prices, so OneUptime has nothing to refuse.
    pub(crate) async fn handle_azure_webhook(
        &self,
        azure: &AzureMarketplaceAdapter,
        call: &AzureWebhookCall,
    ) -> Result<(), InboundError> {
        let api = azure.api();
        let operation = api
            .get_operation(&call.subscription_id, &call.operation_id)
            .await?;
        if operation.as_ref().is_some_and(|operation| {
            !operation.action.is_empty() && operation.action != call.action
        }) {
            return Err(InboundError::Failed(
                "The webhook describes an operation Microsoft does not have.".to_string(),
            ));
        }
        let acknowledged = ACTIONS_NEEDING_ACKNOWLEDGEMENT.contains(&call.action.as_str())
            && operation
                .as_ref()
                .is_some_and(|operation| operation.status == "InProgress");
        if acknowledged {
            api.update_operation(&call.subscription_id, &call.operation_id, "Success")
                .await?;
        }
        let Some(subscription) = api.get_subscription(&call.subscription_id).await? else {
            tracing::warn!(
                "Microsoft Marketplace {} for subscription {}, which Microsoft does not have.",
                call.action,
                call.subscription_id
            );
            return Ok(());
        };
        // Accepting a reinstatement is what reinstates it; the read may not show it yet.
        let status = if call.action == "Reinstate" && acknowledged {
            Some(PurchaseStatus::Active)
        } else {
            azure_subscription_status(&subscription.status)
        };
        let marketplace = CloudMarketplaceKind::Azure;
        if status == Some(PurchaseStatus::Cancelled) {
            let purchase = self
                .store
                .find_purchase(marketplace, &subscription.id)
                .await?;
            // Bill what was used up to the cancellation, before it stops being billable.
            if let Some(purchase) =
                purchase.filter(|purchase| purchase.status != Some(PurchaseStatus::Cancelled))
            {
                self.billing.report_final_usage(&purchase).await;
            }
        }
        let mut facts = azure_subscription_facts(&subscription);
        let accepted = operation.filter(|_| acknowledged);
        if let Some(accepted) = accepted {
            if call.action == "ChangePlan" {
                facts.external_plan_id = accepted.plan_id.or(facts.external_plan_id);
            }
            if call.action == "ChangeQuantity" {
                // A count of seats, as Microsoft gives it: far inside i32.
                facts.quantity = accepted
                    .quantity
                    .map(|quantity| quantity as i32)
                    .or(facts.quantity);
            }
        }
        // A subscription Microsoft activated at purchase (auto activation) stays Pending in
        // OneUptime until the buyer has linked a project on the landing page.
        self.record(marketplace, &subscription.id, facts, status)
            .await?;
        tracing::info!(
            "Microsoft Marketplace {} ({}) for subscription {}: now {}.",
            call.action,
            call.status,
            subscription.id,
            subscription.status
        );
        Ok(())
    }

    /// One Google Cloud Pub/Sub message (`GoogleCloudMarketplaceInbound.handleEvent`), its
    /// push token already checked. Acted on by reading the entitlement from the Procurement
    /// API, never by trusting the message's own fields. An order of a buyer who has linked a
    /// project is approved, and so is a plan change; an order of the provider's other product
    /// on the same account (OneUptime Enterprise's Kubernetes app) is left alone.
    /// `provider_id` is this server's (`GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID`).
    pub(crate) async fn handle_google_cloud_event(
        &self,
        google: &GoogleCloudMarketplaceAdapter,
        provider_id: Option<&str>,
        event: &GoogleCloudMarketplaceEvent,
    ) -> Result<(), InboundError> {
        if provider_id
            .is_some_and(|ours| !event.provider_id.is_empty() && event.provider_id != ours)
        {
            tracing::warn!(
                "Google Cloud Marketplace event {} is for provider {}, not this one. Ignored.",
                event.event_id,
                event.provider_id
            );
            return Ok(());
        }
        let marketplace = CloudMarketplaceKind::GoogleCloud;
        if let Some(account_id) = event
            .account_id
            .as_ref()
            .filter(|_| event.event_type == "ACCOUNT_DELETED")
        {
            // Google has deleted the buyer's account: the purchase ends. Deleting a
            // customer's monitoring is never something a marketplace notification does.
            if let Some(purchase) = self.store.find_purchase(marketplace, account_id).await? {
                self.end(&purchase, "ACCOUNT_DELETED").await?;
            }
            return Ok(());
        }
        // ACCOUNT_ACTIVE and anything newer: nothing to do until an entitlement moves.
        let Some(entitlement_id) = event
            .entitlement_id
            .as_ref()
            .filter(|_| event.event_type.starts_with("ENTITLEMENT_"))
        else {
            return Ok(());
        };
        let api = google.api();
        let Some(mut entitlement) = api.get_entitlement(entitlement_id, Utc::now()).await? else {
            // ENTITLEMENT_DELETED: Google has removed it. The purchase it billed has ended.
            if let Some(purchase) = self
                .store
                .find_purchase_by_entitlement_id(marketplace, entitlement_id)
                .await?
            {
                self.end(&purchase, "ENTITLEMENT_DELETED").await?;
            }
            return Ok(());
        };
        if !is_google_entitlement_for(&entitlement, google.service_name()) {
            // Not this product's to approve, bill or end: Google bills it on its own.
            tracing::info!(
                "Google Cloud Marketplace {} for entitlement {} is for product {}, not this one. Ignored.",
                event.event_type,
                entitlement.id,
                entitlement.product.as_deref().unwrap_or_default()
            );
            return Ok(());
        }
        let purchase = self
            .store
            .find_purchase(marketplace, &entitlement.account_id)
            .await?;
        // Approved now only for a buyer who has signed up and linked a project; anyone
        // else's order waits for the purchase page, which approves it as they finish.
        if event.event_type == "ENTITLEMENT_CREATION_REQUESTED"
            && entitlement.state == "ENTITLEMENT_ACTIVATION_REQUESTED"
            && purchase
                .as_ref()
                .is_some_and(|purchase| purchase.project_id.is_some())
        {
            google.approve_entitlement(&entitlement.id).await?;
            entitlement.state = "ENTITLEMENT_ACTIVE".to_string();
        }
        // Every plan bills the same usage units at the same prices: a plan change needs
        // nothing from OneUptime, and is approved as asked.
        if let Some(plan) = entitlement.new_pending_plan.as_ref().filter(|_| {
            event.event_type == "ENTITLEMENT_PLAN_CHANGE_REQUESTED"
                && entitlement.state == "ENTITLEMENT_PENDING_PLAN_CHANGE_APPROVAL"
        }) {
            api.approve_plan_change(&entitlement.id, plan, Utc::now())
                .await?;
        }
        let status = google_entitlement_status(&entitlement.state);
        if let Some(purchase) = &purchase {
            // An old order of the account moved; the one in force is unaffected.
            let is_another_order = purchase
                .external_entitlement_id
                .as_ref()
                .is_some_and(|billed| *billed != entitlement.id);
            if is_another_order && status != Some(PurchaseStatus::Active) {
                return Ok(());
            }
            // Bill what was used up to the cancellation, before it stops being billable.
            if status == Some(PurchaseStatus::Cancelled)
                && purchase.status != Some(PurchaseStatus::Cancelled)
            {
                self.billing.report_final_usage(purchase).await;
            }
        }
        self.record(
            marketplace,
            &entitlement.account_id,
            google_entitlement_facts(&entitlement),
            status,
        )
        .await?;
        tracing::info!(
            "Google Cloud Marketplace {} for account {}: entitlement {} is {}.",
            event.event_type,
            entitlement.account_id,
            entitlement.id,
            entitlement.state
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use base64::Engine as _;

    #[test]
    fn a_failure_a_retry_cures_is_delivered_again_and_any_other_is_acknowledged() {
        ou_testkit::trace_everything();
        let status = |outcome| answer_notification("AWS License Updated", outcome).status();
        assert_eq!(status(Ok(())), StatusCode::OK);
        assert_eq!(
            status(Err(MarketplaceApiError::new(
                "AWS is down",
                Some(503),
                true
            )
            .into())),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            status(Err(MarketplaceApiError::new(
                "Not a Google Cloud Marketplace entitlement ID.",
                None,
                false
            )
            .into())),
            StatusCode::OK
        );
        assert_eq!(
            status(Err("the database is down".to_string().into())),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(not_authorized().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            not_a_notification("Not an EventBridge event.").status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn an_eventbridge_event_is_read_as_node_reads_it() {
        let event = parse_aws_marketplace_event(&json!({
            "detail-type": "License Updated",
            "source": "aws.agreement-marketplace",
            "detail": {
                "agreement": { "id": "agmt-2", "previousAgreementId": "agmt-1", "intent": "RENEW" },
                "license": { "arn": "arn:aws:license-manager::1:license:l-1" },
                "acceptor": { "accountId": "210987654321" },
                "product": { "code": "prod-1" },
                "offer": { "id": "offer-1" },
            },
        }));
        assert_eq!(
            event,
            Some(AwsMarketplaceEvent {
                detail_type: "License Updated".to_string(),
                source: AWS_AGREEMENT_SOURCE.to_string(),
                agreement_id: Some("agmt-2".to_string()),
                previous_agreement_id: Some("agmt-1".to_string()),
                intent: Some("RENEW".to_string()),
                license_arn: Some("arn:aws:license-manager::1:license:l-1".to_string()),
                acceptor_account_id: Some("210987654321".to_string()),
                product_code: Some("prod-1".to_string()),
                offer_id: Some("offer-1".to_string()),
            })
        );
        // No detail, a detail that is not an object, empty or non-string fields: nothing read.
        let bare = parse_aws_marketplace_event(&json!({
            "detail-type": "Purchase Agreement Advisory",
            "detail": { "agreement": "agmt-1", "license": { "arn": "" }, "offer": { "id": 7 } },
        }));
        assert_eq!(
            bare,
            Some(AwsMarketplaceEvent {
                detail_type: "Purchase Agreement Advisory".to_string(),
                source: String::new(),
                agreement_id: None,
                previous_agreement_id: None,
                intent: None,
                license_arn: None,
                acceptor_account_id: None,
                product_code: None,
                offer_id: None,
            })
        );
        assert!(
            parse_aws_marketplace_event(&json!({ "detail-type": "X", "detail": [] })).is_some()
        );
        for not_one in [
            json!({ "detail-type": 7 }),
            json!({ "source": "aws.agreement-marketplace" }),
            json!(["License Updated"]),
            json!("License Updated"),
        ] {
            assert_eq!(parse_aws_marketplace_event(&not_one), None, "{not_one}");
        }
    }

    #[test]
    fn a_microsoft_webhook_call_and_a_google_push_are_read_as_node_reads_them() {
        assert_eq!(
            parse_azure_webhook_call(&json!({
                "id": "op-1", "subscriptionId": "sub-1", "action": "ChangePlan",
                "status": "InProgress", "planId": "ignored",
            })),
            Some(AzureWebhookCall {
                operation_id: "op-1".to_string(),
                subscription_id: "sub-1".to_string(),
                action: "ChangePlan".to_string(),
                status: "InProgress".to_string(),
            })
        );
        assert_eq!(
            parse_azure_webhook_call(
                &json!({ "id": "op-1", "subscriptionId": "sub-1", "action": "Suspend" })
            )
            .map(|call| call.status),
            Some(String::new())
        );
        for not_one in [
            json!({ "subscriptionId": "sub-1", "action": "Suspend" }),
            json!({ "id": "op-1", "action": "Suspend" }),
            json!({ "id": "op-1", "subscriptionId": "sub-1" }),
            json!({ "id": "", "subscriptionId": "sub-1", "action": "Suspend" }),
            json!(["op-1"]),
        ] {
            assert_eq!(parse_azure_webhook_call(&not_one), None, "{not_one}");
        }

        let push = |event: &Value| json!({ "message": { "data": BASE64_STD.encode(event.to_string()), "messageId": "m-1" } });
        assert_eq!(
            parse_google_cloud_push(&push(&json!({
                "eventId": "ev-1",
                "eventType": "ENTITLEMENT_ACTIVE",
                "providerId": "oneuptime-marketplace",
                "entitlement": { "id": "ent-1", "updateTime": "2026-12-18T00:00:00Z" },
                "account": { "id": "acct-1" },
            }))),
            Some(GoogleCloudMarketplaceEvent {
                event_id: "ev-1".to_string(),
                event_type: "ENTITLEMENT_ACTIVE".to_string(),
                provider_id: "oneuptime-marketplace".to_string(),
                entitlement_id: Some("ent-1".to_string()),
                account_id: Some("acct-1".to_string()),
            })
        );
        // Nothing defaults to an event type; the URL-safe alphabet is read too, as Node's
        // `Buffer.from(data, "base64")` reads it.
        let bare = json!({ "entitlement": { "id": "ent~?" } });
        let url_safe = BASE64_STD
            .encode(bare.to_string())
            .replace('+', "-")
            .replace('/', "_");
        assert_eq!(
            parse_google_cloud_push(&json!({ "message": { "data": url_safe } })),
            Some(GoogleCloudMarketplaceEvent {
                event_id: String::new(),
                event_type: String::new(),
                provider_id: String::new(),
                entitlement_id: Some("ent~?".to_string()),
                account_id: None,
            })
        );
        for not_one in [
            json!({ "eventType": "ENTITLEMENT_ACTIVE", "entitlement": { "id": "ent-1" } }),
            json!({ "message": "data" }),
            json!({ "message": { "data": 7 } }),
            json!({ "message": { "data": "!!!not base64" } }),
            json!({ "message": { "data": BASE64_STD.encode("not json") } }),
            json!({ "message": { "data": BASE64_STD.encode("[1, 2]") } }),
        ] {
            assert_eq!(parse_google_cloud_push(&not_one), None, "{not_one}");
        }
        assert_eq!(
            InboundError::from("the database is down".to_string()).to_string(),
            "the database is down"
        );
    }
}
