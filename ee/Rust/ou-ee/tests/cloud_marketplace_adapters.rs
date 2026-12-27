//! What each cloud marketplace's adapter makes of each answer its marketplace
//! gives (`ee/Server/CloudMarketplace/AWS/AwsMarketplaceAdapter.ts`,
//! `Azure/AzureMarketplaceAdapter.ts`, `GoogleCloud/GoogleCloudMarketplaceAdapter.ts`,
//! `Vercel/VercelMarketplaceAdapter.ts`), and which adapters a server's settings
//! make (`MarketplaceConfig`): a purchase as the database holds it, one record of
//! usage, and stand-ins for AWS Marketplace, Microsoft Entra and Microsoft
//! Marketplace, and Google's token endpoint, Procurement API and Service Control,
//! that answer as each documents.

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/google_service_account.rs"]
mod google_service_account;

use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use chrono::{DateTime, Utc};
use fake_marketplace::{closed_origin, FakeMarketplace};
use google_service_account::service_account_key;
use ou_config::EnvSource;
use ou_ee::cloud_marketplace_adapters::{
    aws_agreement_status, azure_subscription_facts, azure_subscription_status,
    current_google_entitlement, google_entitlement_status, is_google_entitlement_for,
    ActivationRefusal, AwsMarketplaceAdapter, AzureMarketplaceAdapter, CloudMarketplaceAdapters,
    CloudMarketplaceSettings, GoogleCloudMarketplaceAdapter, MarketplaceAdapter,
    MarketplacePurchase, MarketplacePurchaseFacts, MarketplaceStatus, MarketplaceUsageRecord,
    MarketplaceUsageResult, PurchaseStatus, UsageOutcome, VercelMarketplaceAdapter,
};
use ou_ee::cloud_marketplace_apis::{AwsSellerApi, AzureSaasApi};
use ou_ee::marketplace::CloudMarketplaceKind;
use ou_ee::marketplace_api::{
    marketplace_http_client, GoogleCloudEndpoints, GoogleCloudEntitlement,
    GoogleCloudMarketplaceApi, GoogleServiceAccountKey, MARKETPLACE_HTTP_TIMEOUT,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the adapter makes of a usage record: its outcome, the marketplace's ID of the record,
/// what went wrong, and whether the buyer can no longer be billed.
type Outcome<'a> = (UsageOutcome, Option<&'a str>, Option<&'a str>, bool);

/// A marketplace's answer to a usage record (its status and body), and the outcome made of it.
type AnswerCase<'a> = (u16, Value, Outcome<'a>);

/// Service Control's answer to `check`, and the outcome made of it: no record ID is ever kept
/// from a check.
type CheckCase<'a> = (u16, Value, (UsageOutcome, Option<&'a str>, bool));

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|moment| moment.with_timezone(&Utc))
        .unwrap_or_default()
}

fn purchase(marketplace: CloudMarketplaceKind) -> MarketplacePurchase {
    MarketplacePurchase {
        id: Uuid::new_v4(),
        marketplace,
        external_subscription_id: "purchase-1".to_string(),
        external_customer_id: Some("210987654321".to_string()),
        external_entitlement_id: Some("agmt-1".to_string()),
        external_offer_id: None,
        external_plan_id: Some("pay-as-you-go".to_string()),
        quantity: None,
        usage_reporting_id: None,
        status: Some(PurchaseStatus::Active),
        external_state: None,
        project_id: Some(Uuid::new_v4()),
        linked_at: None,
        is_usage_metered: true,
        usage_reported_until: None,
        unreported_usage_in_usd: 0.0,
        details: None,
    }
}

fn record() -> MarketplaceUsageRecord {
    MarketplaceUsageRecord {
        report_id: Uuid::new_v4(),
        quantity: 250,
        period_start: at("2026-12-10T09:00:00Z"),
        period_end: at("2026-12-10T10:00:00Z"),
        project_id: Uuid::new_v4(),
    }
}

fn outcome(result: &MarketplaceUsageResult) -> Outcome<'_> {
    (
        result.outcome,
        result.external_report_id.as_deref(),
        result.error.as_deref(),
        result.is_purchase_inactive,
    )
}

async fn aws(fake: &FakeMarketplace) -> Result<AwsMarketplaceAdapter, Box<dyn std::error::Error>> {
    Ok(AwsMarketplaceAdapter::new(
        AwsSellerApi::new(
            marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT),
            "AKIAOUSELLER",
            "seller-secret",
        )
        .with_origin(fake.serve().await?),
    ))
}

/// The adapter, sending to `api` and asking `entra` for tokens, and the API's origin.
async fn azure(
    api: &FakeMarketplace,
    entra: &FakeMarketplace,
) -> Result<(AzureMarketplaceAdapter, String), Box<dyn std::error::Error>> {
    let origin = api.serve().await?;
    let adapter = AzureMarketplaceAdapter::new(
        AzureSaasApi::new(
            marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT),
            "tenant-of-the-offer",
            "fulfillment-app",
            "app-secret",
        )
        .with_origins(&origin, &entra.serve().await?),
    );
    Ok((adapter, origin))
}

#[tokio::test]
async fn each_answer_aws_gives_a_usage_record_is_its_outcome() -> TestResult {
    let fake = FakeMarketplace::default();
    let adapter = aws(&fake).await?;
    let not_billed =
        "AWS already billed another record for this license in this hour (DuplicateRecord).";
    let cases: Vec<AnswerCase<'_>> = vec![
        (
            200,
            json!({ "Results": [{ "Status": "Success", "MeteringRecordId": "mr-1" }] }),
            (UsageOutcome::Accepted, Some("mr-1"), None, false),
        ),
        (
            200,
            json!({ "Results": [{ "Status": "Success" }] }),
            (UsageOutcome::Accepted, None, None, false),
        ),
        (
            200,
            json!({ "Results": [{ "Status": "DuplicateRecord" }] }),
            (UsageOutcome::Rejected, None, Some(not_billed), false),
        ),
        (
            200,
            json!({ "Results": [{ "Status": "CustomerNotSubscribed" }] }),
            (
                UsageOutcome::Rejected,
                None,
                Some("AWS says the buyer is not subscribed any more."),
                true,
            ),
        ),
        (
            200,
            json!({ "Results": [{ "Status": "SomethingNew" }] }),
            (
                UsageOutcome::Rejected,
                None,
                Some("AWS refused the record: SomethingNew"),
                false,
            ),
        ),
        (
            200,
            json!({ "Results": [] }),
            (UsageOutcome::Retry, None, Some("AWS did not process the record."), false),
        ),
        (
            200,
            json!({ "Results": [{ "Status": "Unprocessed" }] }),
            (UsageOutcome::Retry, None, Some("AWS did not process the record."), false),
        ),
        (
            400,
            json!({ "__type": "com.amazonaws.marketplace#ThrottlingException", "message": "Slow down" }),
            (
                UsageOutcome::Retry,
                None,
                Some("AWS Marketplace BatchMeterUsage failed (HTTP 400, ThrottlingException): {\"__type\":\"com.amazonaws.marketplace#ThrottlingException\",\"message\":\"Slow down\"}"),
                false,
            ),
        ),
        (
            400,
            json!({ "__type": "InvalidUsageDimensionException" }),
            (
                UsageOutcome::Rejected,
                None,
                Some("AWS Marketplace BatchMeterUsage failed (HTTP 400, InvalidUsageDimensionException): {\"__type\":\"InvalidUsageDimensionException\"}"),
                false,
            ),
        ),
        (
            503,
            json!("unavailable"),
            (
                UsageOutcome::Retry,
                None,
                Some("AWS Marketplace BatchMeterUsage failed (HTTP 503): \"unavailable\""),
                false,
            ),
        ),
    ];
    for (status, body, expected) in cases {
        fake.answer_json(status, body.clone());
        let result = adapter
            .report_usage(&purchase(CloudMarketplaceKind::Aws), &record())
            .await;
        assert_eq!(outcome(&result), expected, "{body}");
    }
    // A purchase recorded without the buyer's account is never sent.
    let sent = fake.seen().len();
    let unknown = MarketplacePurchase {
        external_customer_id: None,
        ..purchase(CloudMarketplaceKind::Aws)
    };
    let result = adapter.report_usage(&unknown, &record()).await;
    assert_eq!(
        outcome(&result),
        (
            UsageOutcome::Rejected,
            None,
            Some("The buyer's AWS account ID is not known."),
            false
        )
    );
    assert_eq!(fake.seen().len(), sent);
    assert_eq!(adapter.marketplace(), CloudMarketplaceKind::Aws);
    assert!(adapter.keeps_one_report_per_hour());
    assert!(!format!("{adapter:?}").contains("seller-secret"));
    Ok(())
}

#[tokio::test]
async fn an_aws_agreement_is_read_into_where_its_purchase_stands() -> TestResult {
    let fake = FakeMarketplace::default();
    let adapter = aws(&fake).await?;
    let aws_purchase = purchase(CloudMarketplaceKind::Aws);
    fake.answer_json(
        200,
        json!({ "agreementId": "agmt-1", "status": "ACTIVE", "proposalSummary": { "offerId": "offer-1" } }),
    );
    let status = adapter
        .fetch_status(&aws_purchase)
        .await?
        .ok_or("a status")?;
    assert_eq!(status.status, PurchaseStatus::Active);
    assert_eq!(status.facts.external_state.as_deref(), Some("ACTIVE"));
    assert_eq!(status.facts.external_offer_id.as_deref(), Some("offer-1"));
    // A renewed agreement goes on under its successor: nothing to say.
    fake.answer_json(200, json!({ "status": "RENEWED" }));
    assert_eq!(adapter.fetch_status(&aws_purchase).await?, None);
    // An agreement AWS does not have.
    fake.answer_json(404, json!({ "__type": "ResourceNotFoundException" }));
    assert_eq!(adapter.fetch_status(&aws_purchase).await?, None);
    fake.answer_json(
        400,
        json!({ "__type": "ResourceNotFoundException", "message": "no agreement" }),
    );
    assert_eq!(adapter.fetch_status(&aws_purchase).await?, None);
    fake.answer_json(403, json!({ "__type": "AccessDeniedException" }));
    let denied = adapter.fetch_status(&aws_purchase).await;
    assert!(
        denied.as_ref().is_err_and(|err| err.message
            == "AWS Marketplace DescribeAgreement failed (HTTP 403, AccessDeniedException): {\"__type\":\"AccessDeniedException\"}"
            && !err.is_retryable),
        "{denied:?}"
    );
    let calls = fake.seen().len();
    // No agreement to read it by.
    let unread = MarketplacePurchase {
        external_entitlement_id: None,
        ..aws_purchase
    };
    assert_eq!(adapter.fetch_status(&unread).await?, None);
    assert_eq!(fake.seen().len(), calls);

    for (status, expected) in [
        ("ACTIVE", Some(PurchaseStatus::Active)),
        ("CANCELLED", Some(PurchaseStatus::Cancelled)),
        ("EXPIRED", Some(PurchaseStatus::Cancelled)),
        ("TERMINATED", Some(PurchaseStatus::Cancelled)),
        ("ARCHIVED", Some(PurchaseStatus::Cancelled)),
        ("ROLLED_BACK", Some(PurchaseStatus::Cancelled)),
        ("RENEWED", None),
        ("REPLACED", None),
        ("SUPERSEDED", None),
    ] {
        assert_eq!(aws_agreement_status(status), expected, "{status}");
    }
    Ok(())
}

#[tokio::test]
async fn aws_not_reached_is_a_record_sent_again_later() -> TestResult {
    let adapter = AwsMarketplaceAdapter::new(
        AwsSellerApi::new(
            marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT),
            "AKIAOUSELLER",
            "seller-secret",
        )
        .with_origin(closed_origin().await?),
    );
    let result = adapter
        .report_usage(&purchase(CloudMarketplaceKind::Aws), &record())
        .await;
    assert_eq!(result.outcome, UsageOutcome::Retry);
    assert!(
        result.error.as_deref().is_some_and(
            |error| error.starts_with("AWS Marketplace BatchMeterUsage request failed: ")
        ),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn each_answer_microsoft_gives_a_usage_event_is_its_outcome() -> TestResult {
    let (api, entra) = (FakeMarketplace::default(), FakeMarketplace::default());
    let (adapter, origin) = azure(&api, &entra).await?;
    // One token, kept while it lasts.
    entra.answer_json(200, json!({ "access_token": "entra-token" }));
    let event = |status: &str, extra: Value| {
        let mut result = Map::new();
        result.insert("status".to_string(), json!(status));
        if let Value::Object(extra) = extra {
            result.extend(extra);
        }
        json!({ "result": [Value::Object(result)] })
    };
    let kept = |quantity: Value| {
        json!({ "error": { "code": "Conflict", "additionalInfo": { "acceptedMessage": {
            "usageEventId": "ue-kept", "quantity": quantity,
        } } } })
    };
    let cases: Vec<AnswerCase<'_>> = vec![
        (
            200,
            event("Accepted", json!({ "usageEventId": "ue-1" })),
            (UsageOutcome::Accepted, Some("ue-1"), None, false),
        ),
        (
            200,
            event("Duplicate", kept(json!(250))),
            (UsageOutcome::Accepted, Some("ue-kept"), None, false),
        ),
        (
            200,
            event("Duplicate", kept(json!(null))),
            (UsageOutcome::Accepted, Some("ue-kept"), None, false),
        ),
        (
            200,
            event("Duplicate", json!({ "usageEventId": "ue-own" })),
            (UsageOutcome::Accepted, Some("ue-own"), None, false),
        ),
        (
            200,
            event("Duplicate", kept(json!(12.5))),
            (
                UsageOutcome::Rejected,
                None,
                Some("Microsoft already has another usage event for this hour (12.5 units, event ue-kept)."),
                false,
            ),
        ),
        (
            200,
            event("Duplicate", json!({ "error": { "additionalInfo": { "acceptedMessage": { "quantity": 3 } } } })),
            (
                UsageOutcome::Rejected,
                None,
                Some("Microsoft already has another usage event for this hour (3 units)."),
                false,
            ),
        ),
        (
            200,
            event("ResourceNotActive", json!({})),
            (
                UsageOutcome::Rejected,
                None,
                Some("Microsoft says the subscription is not active."),
                true,
            ),
        ),
        (
            200,
            event("Error", json!({ "error": { "code": "InternalError" } })),
            (
                UsageOutcome::Retry,
                None,
                Some("Microsoft could not record the event (InternalError)."),
                false,
            ),
        ),
        (
            200,
            event("Error", json!({})),
            (
                UsageOutcome::Retry,
                None,
                Some("Microsoft could not record the event."),
                false,
            ),
        ),
        (
            200,
            event("Expired", json!({ "error": { "code": "BadArgument" } })),
            (
                UsageOutcome::Rejected,
                None,
                Some("Microsoft refused the event: Expired (BadArgument)"),
                false,
            ),
        ),
        (
            200,
            json!({ "result": [] }),
            (UsageOutcome::Retry, None, Some("Microsoft returned no result."), false),
        ),
        (
            400,
            json!({ "message": "One or more errors have occurred." }),
            (
                UsageOutcome::Rejected,
                None,
                Some("Microsoft Marketplace API request failed (POST {api}/api/batchUsageEvent, HTTP 400): {\"message\":\"One or more errors have occurred.\"}"),
                false,
            ),
        ),
    ];
    for (status, body, (expected_outcome, id, error, inactive)) in cases {
        api.answer_json(status, body.clone());
        let result = adapter
            .report_usage(&purchase(CloudMarketplaceKind::Azure), &record())
            .await;
        let error = error.map(|error| error.replace("{api}", &origin));
        assert_eq!(
            outcome(&result),
            (expected_outcome, id, error.as_deref(), inactive),
            "{body}"
        );
    }
    assert_eq!(entra.seen().len(), 1);
    // A subscription whose plan is not known yet waits for the next read-back.
    let sent = api.seen().len();
    let planless = MarketplacePurchase {
        external_plan_id: None,
        ..purchase(CloudMarketplaceKind::Azure)
    };
    let result = adapter.report_usage(&planless, &record()).await;
    assert_eq!(
        outcome(&result),
        (
            UsageOutcome::Retry,
            None,
            Some("The subscription's plan is not known yet."),
            false
        )
    );
    assert_eq!(api.seen().len(), sent);
    assert!(adapter.keeps_one_report_per_hour());
    assert!(!format!("{adapter:?}").contains("app-secret"));

    // HTTP 401 evicts the cached Entra token and retries once with a fresh token.
    api.clear();
    entra.clear();
    api.answer_json(401, json!({ "message": "token revoked" }));
    entra.answer_json(
        200,
        json!({ "access_token": "entra-token-fresh", "expires_in": 3600 }),
    );
    api.answer_json(
        200,
        event("Accepted", json!({ "usageEventId": "ue-after-401" })),
    );
    let result = adapter
        .report_usage(&purchase(CloudMarketplaceKind::Azure), &record())
        .await;
    assert_eq!(
        outcome(&result),
        (UsageOutcome::Accepted, Some("ue-after-401"), None, false)
    );
    assert_eq!(entra.seen().len(), 1);
    let retried = api.seen();
    assert_eq!(retried.len(), 2);
    assert_eq!(retried[0].header("authorization"), "Bearer entra-token");
    assert_eq!(
        retried[1].header("authorization"),
        "Bearer entra-token-fresh"
    );

    // If the fresh token still receives HTTP 401, do not loop; return non-retryable failure.
    api.clear();
    entra.clear();
    api.answer_json(401, json!({ "message": "unauthorized-1" }));
    entra.answer_json(
        200,
        json!({ "access_token": "entra-token-still-bad", "expires_in": 3600 }),
    );
    api.answer_json(401, json!({ "message": "unauthorized-2" }));
    let result = adapter
        .report_usage(&purchase(CloudMarketplaceKind::Azure), &record())
        .await;
    assert_eq!(result.outcome, UsageOutcome::Rejected);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|err| err.contains("HTTP 401") && err.contains("unauthorized-2")),
        "{result:?}"
    );
    assert_eq!(entra.seen().len(), 1);
    assert_eq!(api.seen().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_saas_subscription_is_read_into_where_its_purchase_stands() -> TestResult {
    let (api, entra) = (FakeMarketplace::default(), FakeMarketplace::default());
    let (adapter, _) = azure(&api, &entra).await?;
    // A token without a lifetime is good for an hour.
    entra.answer_json(
        200,
        json!({ "access_token": "entra-token", "expires_in": "soon" }),
    );
    let azure_purchase = purchase(CloudMarketplaceKind::Azure);
    api.answer_json(
        200,
        json!({
            "id": "purchase-1",
            "subscriptionName": "Acme",
            "offerId": " oneuptime-cloud ",
            "planId": "pay-as-you-go",
            "quantity": 5,
            "saasSubscriptionStatus": "Subscribed",
            "purchaser": { "emailId": "buyer@acme.test", "tenantId": "purchaser-tenant" },
            "beneficiary": {},
            "isFreeTrial": true,
            "isTest": true,
        }),
    );
    let status = adapter
        .fetch_status(&azure_purchase)
        .await?
        .ok_or("a status")?;
    assert_eq!(status.status, PurchaseStatus::Active);
    let facts = status.facts;
    // The purchaser's tenant and email when the beneficiary names none.
    assert_eq!(
        facts.external_customer_id.as_deref(),
        Some("purchaser-tenant")
    );
    assert_eq!(facts.purchaser_email.as_deref(), Some("buyer@acme.test"));
    assert_eq!(facts.external_offer_id.as_deref(), Some("oneuptime-cloud"));
    assert_eq!(facts.quantity, Some(5));
    assert_eq!(facts.is_free_trial, Some(true));
    let details = facts.details.ok_or("details")?;
    assert_eq!(details["name"], json!("Acme"));
    assert_eq!(details["isTest"], json!(true));
    assert_eq!(details["termUnit"], Value::Null);

    // A status OneUptime has no word for, and a subscription Microsoft does not have.
    api.answer_json(
        200,
        json!({ "id": "purchase-1", "saasSubscriptionStatus": "NotStarted" }),
    );
    assert_eq!(adapter.fetch_status(&azure_purchase).await?, None);
    api.answer_json(200, json!({ "saasSubscriptionStatus": "Subscribed" }));
    assert_eq!(adapter.fetch_status(&azure_purchase).await?, None);
    api.answer_json(404, json!({}));
    assert_eq!(adapter.fetch_status(&azure_purchase).await?, None);
    api.answer_json(500, json!({}));
    assert!(adapter
        .fetch_status(&azure_purchase)
        .await
        .is_err_and(|err| err.is_retryable));
    assert_eq!(entra.seen().len(), 1);

    for (status, expected) in [
        ("PendingFulfillmentStart", Some(PurchaseStatus::Pending)),
        ("Subscribed", Some(PurchaseStatus::Active)),
        (" Suspended ", Some(PurchaseStatus::Suspended)),
        ("Unsubscribed", Some(PurchaseStatus::Cancelled)),
        ("NotStarted", None),
    ] {
        assert_eq!(azure_subscription_status(status), expected, "{status}");
    }
    let parsed = AzureSaasApi::parse_subscription(
        json!({ "id": "s", "name": "named", "subscriptionName": "other", "quantity": 0,
                "beneficiary": { "tenantId": "beneficiary-tenant", "emailId": "b@acme.test" },
                "purchaser": { "tenantId": "purchaser-tenant" },
                "term": { "startDate": "2026-12-01", "endDate": "", "termUnit": "P1M" },
                "autoRenew": false })
        .as_object()
        .ok_or("an object")?,
    )
    .ok_or("a subscription")?;
    assert_eq!(parsed.name.as_deref(), Some("named"));
    assert_eq!(parsed.quantity, None);
    assert_eq!(parsed.term_end_date, None);
    assert_eq!(parsed.auto_renew, Some(false));
    let facts = azure_subscription_facts(&parsed);
    assert_eq!(
        facts.external_customer_id.as_deref(),
        Some("beneficiary-tenant")
    );
    assert_eq!(facts.purchaser_email.as_deref(), Some("b@acme.test"));
    Ok(())
}

#[tokio::test]
async fn an_entra_token_that_cannot_be_had_is_said_plainly() -> TestResult {
    let (api, entra) = (FakeMarketplace::default(), FakeMarketplace::default());
    let (adapter, _) = azure(&api, &entra).await?;
    let azure_purchase = purchase(CloudMarketplaceKind::Azure);
    // An answer with no token in it.
    entra.answer_json(200, json!({ "token_type": "Bearer" }));
    let result = adapter.report_usage(&azure_purchase, &record()).await;
    assert_eq!(
        outcome(&result),
        (
            UsageOutcome::Rejected,
            None,
            Some("Could not get a Microsoft Entra access token (HTTP 200):  "),
            false
        )
    );
    entra.answer_json(503, json!({ "error": "temporarily_unavailable" }));
    let result = adapter.report_usage(&azure_purchase, &record()).await;
    assert_eq!(result.outcome, UsageOutcome::Retry);
    assert!(api.seen().is_empty());
    // Entra and Microsoft not reached.
    let unreachable = AzureMarketplaceAdapter::new(
        AzureSaasApi::new(
            marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT),
            "tenant",
            "client",
            "secret",
        )
        .with_origins(&closed_origin().await?, &closed_origin().await?),
    );
    let result = unreachable.report_usage(&azure_purchase, &record()).await;
    assert_eq!(result.outcome, UsageOutcome::Retry);
    assert!(
        result.error.as_deref().is_some_and(
            |error| error.starts_with("Could not get a Microsoft Entra access token: ")
        ),
        "{result:?}"
    );
    entra.answer_json(
        200,
        json!({ "access_token": "entra-token", "expires_in": 3600 }),
    );
    let unreached_api = AzureMarketplaceAdapter::new(
        AzureSaasApi::new(
            marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT),
            "tenant",
            "client",
            "secret",
        )
        .with_origins(&closed_origin().await?, &entra.serve().await?),
    );
    let result = unreached_api.report_usage(&azure_purchase, &record()).await;
    assert_eq!(result.outcome, UsageOutcome::Retry);
    assert!(
        result.error.as_deref().is_some_and(
            |error| error.starts_with("Microsoft Marketplace API request failed (POST ")
        ),
        "{result:?}"
    );
    Ok(())
}

/// The product's Service Control service, and its usage metric.
const GOOGLE_SERVICE: &str = "oneuptime-cloud.endpoints.oneuptime-marketplace.cloud.goog";
const GOOGLE_METRIC: &str =
    "oneuptime-cloud.endpoints.oneuptime-marketplace.cloud.goog/usage_units";

/// The adapter, as provider `provider_id` with a service account key of its own, sending
/// everything to `fake`.
async fn google(
    fake: &FakeMarketplace,
    provider_id: &str,
) -> Result<GoogleCloudMarketplaceAdapter, Box<dyn std::error::Error>> {
    let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
    let key = service_account_key(
        &key,
        "marketplace@oneuptime-marketplace.iam.gserviceaccount.com",
    )?;
    let origin = fake.serve().await?;
    let api = GoogleCloudMarketplaceApi::new(
        marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT),
        provider_id,
        GoogleServiceAccountKey::parse(&key).ok_or("a key")?,
        Some(GOOGLE_SERVICE.to_string()),
    )
    .with_endpoints(GoogleCloudEndpoints {
        token_url: format!("{origin}/token"),
        procurement_base_url: format!("{origin}/procurement/v1"),
        service_control_base_url: format!("{origin}/control/v1"),
    });
    Ok(GoogleCloudMarketplaceAdapter::new(
        api,
        GOOGLE_SERVICE,
        GOOGLE_METRIC,
    ))
}

/// A purchase through the buyer's procurement account, metered against its entitlement.
fn google_purchase() -> MarketplacePurchase {
    MarketplacePurchase {
        external_subscription_id: "E-1234-ABCD".to_string(),
        external_customer_id: Some("E-1234-ABCD".to_string()),
        external_entitlement_id: Some("ent-current".to_string()),
        usage_reporting_id: Some("project_number:998877665544".to_string()),
        ..purchase(CloudMarketplaceKind::GoogleCloud)
    }
}

#[tokio::test]
async fn google_is_checked_then_reported_one_operation_under_the_reports_own_id() -> TestResult {
    let fake = FakeMarketplace::default();
    let adapter = google(&fake, "oneuptime-marketplace").await?;
    let usage = record();
    fake.answer_json(
        200,
        json!({ "access_token": "ya29.token", "expires_in": 3599 }),
    );
    fake.answer_json(200, json!({ "operationId": usage.report_id }));
    fake.answer_json(200, json!({}));
    let result = adapter.report_usage(&google_purchase(), &usage).await;
    assert_eq!(
        outcome(&result),
        (
            UsageOutcome::Accepted,
            Some(usage.report_id.to_string().as_str()),
            None,
            false
        )
    );
    let seen = fake.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].uri, "/token");
    let operation = json!({
        "operationId": usage.report_id,
        "operationName": "OneUptime usage",
        "consumerId": "project_number:998877665544",
        "startTime": "2026-12-10T09:00:00.000Z",
        "endTime": "2026-12-10T10:00:00.000Z",
        "metricValueSets": [{
            "metricName": GOOGLE_METRIC,
            "metricValues": [{ "int64Value": "250" }],
        }],
    });
    assert_eq!(
        seen[1].uri,
        format!("/control/v1/services/{GOOGLE_SERVICE}:check")
    );
    assert_eq!(seen[1].header("authorization"), "Bearer ya29.token");
    assert_eq!(seen[1].json(), json!({ "operation": operation }));
    // The labels Cloud Billing is passed go on the report alone: a check with them is refused.
    let mut labelled = operation;
    labelled["userLabels"] =
        json!({ "cloudmarketplace.googleapis.com/resource_name": usage.project_id });
    assert_eq!(
        seen[2].uri,
        format!("/control/v1/services/{GOOGLE_SERVICE}:report")
    );
    assert_eq!(seen[2].json(), json!({ "operations": [labelled] }));
    // Service Control counts each report by its operation ID, whatever its hour.
    assert!(!adapter.keeps_one_report_per_hour());
    assert_eq!(adapter.marketplace(), CloudMarketplaceKind::GoogleCloud);
    Ok(())
}

#[tokio::test]
async fn each_answer_service_control_gives_is_its_outcome() -> TestResult {
    let fake = FakeMarketplace::default();
    let adapter = google(&fake, "oneuptime-marketplace").await?;
    fake.answer_json(
        200,
        json!({ "access_token": "ya29.token", "expires_in": 3599 }),
    );
    let checks: Vec<CheckCase<'_>> = vec![
        // A buyer who can no longer be billed: the purchase is read again.
        (
            200,
            json!({ "checkErrors": [
                { "code": "SERVICE_NOT_ACTIVATED", "detail": "Not enabled" },
                { "code": "BILLING_DISABLED" },
            ] }),
            (
                UsageOutcome::Rejected,
                Some("SERVICE_NOT_ACTIVATED: Not enabled; BILLING_DISABLED"),
                true,
            ),
        ),
        (
            200,
            json!({ "checkErrors": [{ "code": "PERMISSION_DENIED", "detail": "no" }] }),
            (UsageOutcome::Rejected, Some("PERMISSION_DENIED: no"), false),
        ),
        (
            503,
            json!({ "error": { "code": 503 } }),
            (
                UsageOutcome::Retry,
                Some("Google Cloud API request failed (POST {origin}/control/v1/services/{service}:check, HTTP 503): {\"error\":{\"code\":503}}"),
                false,
            ),
        ),
        (
            400,
            json!({}),
            (
                UsageOutcome::Rejected,
                Some("Google Cloud API request failed (POST {origin}/control/v1/services/{service}:check, HTTP 400): {}"),
                false,
            ),
        ),
    ];
    for (status, body, (expected, error, inactive)) in checks {
        fake.answer_json(status, body.clone());
        let result = adapter.report_usage(&google_purchase(), &record()).await;
        let origin = result
            .error
            .as_deref()
            .and_then(|said| said.split_once("(POST "))
            .and_then(|(_, rest)| rest.split_once("/control"))
            .map(|(origin, _)| origin.to_string())
            .unwrap_or_default();
        let error = error.map(|error| {
            error
                .replace("{origin}", &origin)
                .replace("{service}", GOOGLE_SERVICE)
        });
        assert_eq!(
            outcome(&result),
            (expected, None, error.as_deref(), inactive),
            "{body}"
        );
    }
    // A check that passes, and a report that does not: the buyer is still a buyer.
    fake.answer_json(200, json!({}));
    fake.answer_json(
        200,
        json!({ "reportErrors": [{ "status": { "code": 3, "message": "CONSUMER_INVALID" } }] }),
    );
    let result = adapter.report_usage(&google_purchase(), &record()).await;
    assert_eq!(
        outcome(&result),
        (
            UsageOutcome::Rejected,
            None,
            Some("3: CONSUMER_INVALID"),
            false
        )
    );

    // Transient Service Control checkErrors and reportErrors are retried rather than dropped.
    for code in [
        "SERVICE_STATUS_UNAVAILABLE",
        "BILLING_STATUS_UNAVAILABLE",
        "QUOTA_CHECK_UNAVAILABLE",
        "NAMESPACE_LOOKUP_UNAVAILABLE",
    ] {
        fake.answer_json(
            200,
            json!({ "checkErrors": [{ "code": code, "detail": "transient" }] }),
        );
        let result = adapter.report_usage(&google_purchase(), &record()).await;
        let expected = format!("{code}: transient");
        assert_eq!(
            outcome(&result),
            (UsageOutcome::Retry, None, Some(expected.as_str()), false),
            "{code}"
        );
    }
    // Mixed transient + inactive consumer check errors remain rejected & inactive.
    fake.answer_json(
        200,
        json!({ "checkErrors": [
            { "code": "SERVICE_STATUS_UNAVAILABLE" },
            { "code": "BILLING_DISABLED" },
        ] }),
    );
    let result = adapter.report_usage(&google_purchase(), &record()).await;
    assert_eq!(
        outcome(&result),
        (
            UsageOutcome::Rejected,
            None,
            Some("SERVICE_STATUS_UNAVAILABLE; BILLING_DISABLED"),
            true
        )
    );
    for (code_val, label) in [
        (json!(2), "2"),
        (json!(4), "4"),
        (json!(8), "8"),
        (json!(10), "10"),
        (json!(13), "13"),
        (json!(14), "14"),
        (json!("UNAVAILABLE"), "UNAVAILABLE"),
        (json!("DEADLINE_EXCEEDED"), "DEADLINE_EXCEEDED"),
    ] {
        fake.answer_json(200, json!({}));
        fake.answer_json(
            200,
            json!({ "reportErrors": [{ "status": { "code": code_val, "message": "try again" } }] }),
        );
        let result = adapter.report_usage(&google_purchase(), &record()).await;
        let expected = format!("{label}: try again");
        assert_eq!(
            outcome(&result),
            (UsageOutcome::Retry, None, Some(expected.as_str()), false),
            "{label}"
        );
    }

    // HTTP 401 evicts the cached Google OAuth token and retries once with a fresh token.
    fake.clear();
    let usage = record();
    fake.answer_json(401, json!({ "error": "expired" }));
    fake.answer_json(
        200,
        json!({ "access_token": "ya29.fresh", "expires_in": 3599 }),
    );
    fake.answer_json(200, json!({}));
    fake.answer_json(200, json!({}));
    let result = adapter.report_usage(&google_purchase(), &usage).await;
    assert_eq!(
        outcome(&result),
        (
            UsageOutcome::Accepted,
            Some(usage.report_id.to_string().as_str()),
            None,
            false
        )
    );
    let seen = fake.seen();
    assert_eq!(seen.len(), 4);
    assert_eq!(seen[0].header("authorization"), "Bearer ya29.token");
    assert_eq!(seen[1].uri, "/token");
    assert_eq!(seen[2].header("authorization"), "Bearer ya29.fresh");
    assert_eq!(seen[3].header("authorization"), "Bearer ya29.fresh");

    // If the fresh Google OAuth token also gets HTTP 401, do not loop; return rejected.
    fake.clear();
    fake.answer_json(401, json!({ "error": "bad-1" }));
    fake.answer_json(
        200,
        json!({ "access_token": "ya29.still-bad", "expires_in": 3599 }),
    );
    fake.answer_json(401, json!({ "error": "bad-2" }));
    let result = adapter.report_usage(&google_purchase(), &record()).await;
    assert_eq!(result.outcome, UsageOutcome::Rejected);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|err| err.contains("HTTP 401") && err.contains("bad-2")),
        "{result:?}"
    );
    assert_eq!(fake.seen().len(), 3);
    // An entitlement whose reporting ID is not known yet waits for the next read-back.
    let sent = fake.seen().len();
    let unknown = MarketplacePurchase {
        usage_reporting_id: None,
        ..google_purchase()
    };
    let result = adapter.report_usage(&unknown, &record()).await;
    assert_eq!(
        outcome(&result),
        (
            UsageOutcome::Retry,
            None,
            Some("The entitlement's usage reporting ID is not known yet."),
            false
        )
    );
    assert_eq!(fake.seen().len(), sent);
    Ok(())
}

#[tokio::test]
async fn a_google_account_is_read_into_the_order_that_bills_it() -> TestResult {
    let fake = FakeMarketplace::default();
    let adapter = google(&fake, "oneuptime-marketplace").await?;
    fake.answer_json(
        200,
        json!({ "access_token": "ya29.token", "expires_in": 3599 }),
    );
    let entitlement = |id: &str, state: &str, product: &str, created: &str| {
        json!({
            "name": format!("providers/oneuptime-marketplace/entitlements/{id}"),
            "account": "providers/oneuptime-marketplace/accounts/E-1234-ABCD",
            "state": state,
            "plan": "pay-as-you-go",
            "product": product,
            "usageReportingId": format!("project_number:{id}"),
            "createTime": created,
            "updateTime": "2026-12-09T00:00:00Z",
        })
    };
    // Two pages: an old order that ended, the Kubernetes app's order - Google bills that one
    // on its own - somebody else's, one with no name, and the order in force.
    fake.answer_json(
        200,
        json!({
            "entitlements": [
                entitlement("ent-old", "ENTITLEMENT_CANCELLED", "oneuptime-cloud", "2026-10-01T00:00:00Z"),
                entitlement("ent-app", "ENTITLEMENT_ACTIVE", "oneuptime-enterprise", "2026-12-05T00:00:00Z"),
                { "name": "providers/oneuptime-marketplace/entitlements/ent-other",
                  "account": "providers/oneuptime-marketplace/accounts/E-9999", "state": "ENTITLEMENT_ACTIVE" },
                { "account": "providers/oneuptime-marketplace/accounts/E-1234-ABCD" },
                "not an entitlement",
            ],
            "nextPageToken": "page 2",
        }),
    );
    fake.answer_json(
        200,
        json!({ "entitlements": [
            entitlement("ent-current", "ENTITLEMENT_PENDING_CANCELLATION", GOOGLE_SERVICE, "2026-11-01T00:00:00Z"),
        ] }),
    );
    let status = adapter
        .fetch_status(&google_purchase())
        .await?
        .ok_or("a status")?;
    // In force until the cancellation lands.
    assert_eq!(status.status, PurchaseStatus::Active);
    let facts = status.facts;
    assert_eq!(
        facts.external_entitlement_id.as_deref(),
        Some("ent-current")
    );
    assert_eq!(facts.external_customer_id.as_deref(), Some("E-1234-ABCD"));
    assert_eq!(facts.external_plan_id.as_deref(), Some("pay-as-you-go"));
    assert_eq!(facts.external_offer_id.as_deref(), Some(GOOGLE_SERVICE));
    assert_eq!(
        facts.usage_reporting_id.as_deref(),
        Some("project_number:ent-current")
    );
    assert_eq!(
        facts.external_state.as_deref(),
        Some("ENTITLEMENT_PENDING_CANCELLATION")
    );
    assert_eq!(
        facts.details,
        Some(json!({
            "entitlement": "providers/oneuptime-marketplace/entitlements/ent-current",
            "plan": "pay-as-you-go",
            "newPendingPlan": null,
            "product": GOOGLE_SERVICE,
            "state": "ENTITLEMENT_PENDING_CANCELLATION",
            "updateTime": "2026-12-09T00:00:00Z",
        }))
    );
    let seen = fake.seen();
    let asked: Vec<(&str, &str)> = seen[1..]
        .iter()
        .map(|request| (request.method.as_str(), request.uri.as_str()))
        .collect();
    assert_eq!(
        asked,
        vec![
            (
                "GET",
                "/procurement/v1/providers/oneuptime-marketplace/entitlements?filter=account%3DE-1234-ABCD"
            ),
            (
                "GET",
                "/procurement/v1/providers/oneuptime-marketplace/entitlements?filter=account%3DE-1234-ABCD&pageToken=page+2"
            ),
        ]
    );
    assert_eq!(seen[1].body, "");
    assert_eq!(seen[1].header("content-type"), "");

    // No order of this product, and one in a state OneUptime has no word for.
    fake.answer_json(200, json!({}));
    assert_eq!(adapter.fetch_status(&google_purchase()).await?, None);
    fake.answer_json(
        200,
        json!({ "entitlements": [entitlement("ent-new", "", "", "2026-12-01T00:00:00Z")] }),
    );
    assert_eq!(adapter.fetch_status(&google_purchase()).await?, None);
    fake.answer_json(500, json!({}));
    assert!(adapter
        .fetch_status(&google_purchase())
        .await
        .is_err_and(|err| err.is_retryable));
    // No ID reaches another path of the API than the account it names.
    let sent = fake.seen().len();
    for id in ["", "../accounts", "E 1", "-E-1", "E-1/../2"] {
        let stray = MarketplacePurchase {
            external_subscription_id: id.to_string(),
            ..google_purchase()
        };
        let refused = adapter.fetch_status(&stray).await;
        assert!(
            refused.as_ref().is_err_and(|err| !err.is_retryable
                && err.message == "Not a Google Cloud Marketplace account ID."),
            "{id}: {refused:?}"
        );
    }
    let elsewhere = google(&fake, "oneuptime/../other").await?;
    assert!(elsewhere
        .fetch_status(&google_purchase())
        .await
        .is_err_and(|err| err.message == "Not a Google Cloud Marketplace provider ID."));
    assert_eq!(fake.seen().len(), sent);
    Ok(())
}

#[test]
fn the_order_in_force_bills_a_google_account_and_then_the_newest_one() {
    let entitlement = |id: &str, state: &str, created: Option<&str>| GoogleCloudEntitlement {
        name: format!("providers/p/entitlements/{id}"),
        id: id.to_string(),
        account_id: "E-1".to_string(),
        state: state.to_string(),
        plan: None,
        new_pending_plan: None,
        product: Some("OneUptime-Cloud".to_string()),
        usage_reporting_id: None,
        create_time: created.map(str::to_string),
        update_time: None,
    };
    let picked = |entitlements: Vec<GoogleCloudEntitlement>| {
        current_google_entitlement(entitlements).map(|entitlement| entitlement.id)
    };
    let (old, newer, newest) = (
        Some("2026-01-01T00:00:00Z"),
        Some("2026-06-01T00:00:00Z"),
        Some("2026-12-01T00:00:00Z"),
    );
    assert_eq!(
        picked(vec![
            entitlement("cancelled", "ENTITLEMENT_CANCELLED", newest),
            entitlement("active", "ENTITLEMENT_ACTIVE", old),
            entitlement(
                "changing",
                "ENTITLEMENT_PENDING_PLAN_CHANGE_APPROVAL",
                newer
            ),
            entitlement("requested", "ENTITLEMENT_ACTIVATION_REQUESTED", newest),
        ])
        .as_deref(),
        Some("changing")
    );
    assert_eq!(
        picked(vec![
            entitlement("cancelled", "ENTITLEMENT_CANCELLED", newest),
            entitlement("requested", "ENTITLEMENT_ACTIVATION_REQUESTED", old),
        ])
        .as_deref(),
        Some("requested")
    );
    assert_eq!(
        picked(vec![
            entitlement("undated", "ENTITLEMENT_CANCELLED", None),
            entitlement("cancelled", "ENTITLEMENT_CANCELLED", old),
            entitlement("suspended", "ENTITLEMENT_SUSPENDED", newer),
        ])
        .as_deref(),
        Some("suspended")
    );
    assert_eq!(picked(Vec::new()), None);

    let order = entitlement("order", "ENTITLEMENT_ACTIVE", old);
    let named = |product: Option<&str>| GoogleCloudEntitlement {
        product: product.map(str::to_string),
        ..order.clone()
    };
    for (product, service, is_ours) in [
        (Some(GOOGLE_SERVICE), GOOGLE_SERVICE, true),
        (Some("oneuptime-cloud"), GOOGLE_SERVICE, true),
        (Some("OneUptime-Cloud"), GOOGLE_SERVICE, true),
        (Some("oneuptime-enterprise"), GOOGLE_SERVICE, false),
        // Nothing to tell it by: taken as this product's.
        (None, GOOGLE_SERVICE, true),
        (Some("oneuptime-enterprise"), "", true),
    ] {
        assert_eq!(
            is_google_entitlement_for(&named(product), service),
            is_ours,
            "{product:?} {service}"
        );
    }
    for (state, expected) in [
        (
            "ENTITLEMENT_ACTIVATION_REQUESTED",
            Some(PurchaseStatus::Pending),
        ),
        ("ENTITLEMENT_ACTIVE", Some(PurchaseStatus::Active)),
        (
            "ENTITLEMENT_PENDING_CANCELLATION",
            Some(PurchaseStatus::Active),
        ),
        (
            "ENTITLEMENT_PENDING_PLAN_CHANGE",
            Some(PurchaseStatus::Active),
        ),
        ("ENTITLEMENT_SUSPENDED", Some(PurchaseStatus::Suspended)),
        ("ENTITLEMENT_CANCELLED", Some(PurchaseStatus::Cancelled)),
        ("ENTITLEMENT_STATE_UNSPECIFIED", None),
    ] {
        assert_eq!(google_entitlement_status(state), expected, "{state}");
    }
}

#[tokio::test]
async fn a_vercel_report_is_taken_as_written() -> TestResult {
    let adapter = VercelMarketplaceAdapter;
    let usage = record();
    let result = adapter
        .report_usage(&purchase(CloudMarketplaceKind::Vercel), &usage)
        .await;
    assert_eq!(result.outcome, UsageOutcome::Accepted);
    assert_eq!(result.external_report_id, Some(usage.report_id.to_string()));
    assert_eq!(
        adapter
            .fetch_status(&purchase(CloudMarketplaceKind::Vercel))
            .await?,
        None
    );
    assert!(!adapter.keeps_one_report_per_hour());
    Ok(())
}

#[test]
fn a_server_sells_through_the_marketplaces_it_has_every_setting_for() -> TestResult {
    let google_key = service_account_key(
        &RsaKeyPair::generate(KeySize::Rsa2048)?,
        "marketplace@oneuptime-marketplace.iam.gserviceaccount.com",
    )?;
    let full = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        (
            "GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID",
            "oneuptime-marketplace",
        ),
        (
            "GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY",
            google_key.as_str(),
        ),
        ("GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME", GOOGLE_SERVICE),
        ("GOOGLE_CLOUD_MARKETPLACE_USAGE_METRIC", GOOGLE_METRIC),
        (
            "GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL",
            "marketplace-pubsub-push@oneuptime-marketplace.iam.gserviceaccount.com",
        ),
        ("AWS_MARKETPLACE_ACCESS_KEY_ID", "AKIAOUSELLER"),
        ("AWS_MARKETPLACE_SECRET_ACCESS_KEY", "seller-secret"),
        ("AWS_MARKETPLACE_PRODUCT_CODE", "prod-oneuptime"),
        ("AWS_MARKETPLACE_EVENTS_SECRET", "events-secret"),
        ("AZURE_MARKETPLACE_TENANT_ID", "tenant"),
        ("AZURE_MARKETPLACE_CLIENT_ID", "client"),
        ("AZURE_MARKETPLACE_CLIENT_SECRET", "azure-secret"),
        ("VERCEL_MARKETPLACE_CLIENT_ID", "oac_client"),
        ("VERCEL_MARKETPLACE_CLIENT_SECRET", "vercel-secret"),
    ]);
    let settings = CloudMarketplaceSettings::from_env(&full);
    let described = format!("{settings:?}");
    for secret in [
        "seller-secret",
        "azure-secret",
        "vercel-secret",
        "PRIVATE KEY",
    ] {
        assert!(!described.contains(secret), "{described}");
    }
    let adapters = CloudMarketplaceAdapters::from_settings(&settings);
    for kind in [
        CloudMarketplaceKind::Aws,
        CloudMarketplaceKind::Azure,
        CloudMarketplaceKind::Vercel,
        CloudMarketplaceKind::GoogleCloud,
    ] {
        assert_eq!(
            adapters.get(kind).map(|adapter| adapter.marketplace()),
            Some(kind)
        );
    }

    // A marketplace missing a setting, or a server not billing at all, sells nothing.
    let partial = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("AWS_MARKETPLACE_ACCESS_KEY_ID", "AKIAOUSELLER"),
        ("AWS_MARKETPLACE_SECRET_ACCESS_KEY", "seller-secret"),
        ("AWS_MARKETPLACE_PRODUCT_CODE", "prod-oneuptime"),
        ("AZURE_MARKETPLACE_TENANT_ID", "tenant"),
        (
            "GOOGLE_CLOUD_MARKETPLACE_PROVIDER_ID",
            "oneuptime-marketplace",
        ),
        ("GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY", "not a key"),
        ("GOOGLE_CLOUD_MARKETPLACE_SERVICE_NAME", GOOGLE_SERVICE),
        ("GOOGLE_CLOUD_MARKETPLACE_USAGE_METRIC", GOOGLE_METRIC),
        (
            "GOOGLE_CLOUD_MARKETPLACE_PUBSUB_SERVICE_ACCOUNT_EMAIL",
            "push@oneuptime.test",
        ),
        ("VERCEL_MARKETPLACE_CLIENT_ID", "oac_client"),
    ]);
    let self_hosted = EnvSource::from_pairs([
        ("AWS_MARKETPLACE_ACCESS_KEY_ID", "AKIAOUSELLER"),
        ("AWS_MARKETPLACE_SECRET_ACCESS_KEY", "seller-secret"),
        ("AWS_MARKETPLACE_PRODUCT_CODE", "prod-oneuptime"),
        ("AWS_MARKETPLACE_EVENTS_SECRET", "events-secret"),
    ]);
    for env in [partial, self_hosted] {
        let adapters =
            CloudMarketplaceAdapters::from_settings(&CloudMarketplaceSettings::from_env(&env));
        for kind in [
            CloudMarketplaceKind::Aws,
            CloudMarketplaceKind::Azure,
            CloudMarketplaceKind::GoogleCloud,
            CloudMarketplaceKind::Vercel,
        ] {
            assert!(adapters.get(kind).is_none(), "{kind:?}");
        }
    }
    Ok(())
}

#[test]
fn a_purchase_status_is_stored_and_reaches_its_project_in_node_s_words() {
    for (stored, status, project) in [
        ("Pending", PurchaseStatus::Pending, "incomplete"),
        ("Active", PurchaseStatus::Active, "active"),
        ("Suspended", PurchaseStatus::Suspended, "unpaid"),
        ("Cancelled", PurchaseStatus::Cancelled, "canceled"),
    ] {
        assert_eq!(PurchaseStatus::parse(stored), Some(status));
        assert_eq!(status.as_str(), stored);
        assert_eq!(status.project_subscription_status(), project);
    }
    // As earlier Rust builds wrote them.
    assert_eq!(
        PurchaseStatus::parse(" active "),
        Some(PurchaseStatus::Active)
    );
    assert_eq!(
        PurchaseStatus::parse("canceled"),
        Some(PurchaseStatus::Cancelled)
    );
    assert_eq!(PurchaseStatus::parse("Refunded"), None);
}

/// What `activate` answered: Active with its facts, or the words the buyer is shown, or that
/// the marketplace could not be asked (and whether the same request may be sent again).
fn activated(
    answer: Result<MarketplaceStatus, ActivationRefusal>,
) -> Result<MarketplaceStatus, String> {
    answer.map_err(|refusal| match refusal {
        ActivationRefusal::Refused(words) => words.to_string(),
        ActivationRefusal::Unreachable(err) => format!("unreachable: {}", err.message),
    })
}

/// AWS activates a purchase itself: OneUptime confirms its agreement is active, and refuses,
/// saying what to do, while AWS is still setting it up or once it ended
/// (`AwsMarketplaceAdapter.activate`).
#[tokio::test]
async fn an_aws_purchase_is_set_up_only_while_its_agreement_is_active() -> TestResult {
    let fake = FakeMarketplace::default();
    let adapter = aws(&fake).await?;
    let aws_purchase = purchase(CloudMarketplaceKind::Aws);
    let setting_up =
        "AWS is still setting up your subscription. Wait a minute, then reload this page.";
    // No agreement to read it by yet, and none AWS has: still setting up.
    let unread = MarketplacePurchase {
        external_entitlement_id: None,
        ..aws_purchase.clone()
    };
    assert_eq!(
        activated(adapter.activate(&unread).await),
        Err(setting_up.to_string())
    );
    assert!(fake.seen().is_empty());
    fake.answer_json(404, json!({ "__type": "ResourceNotFoundException" }));
    assert_eq!(
        activated(adapter.activate(&aws_purchase).await),
        Err(setting_up.to_string())
    );
    // Ended, or replaced by a successor that says where it stands: refused.
    for status in ["CANCELLED", "RENEWED"] {
        fake.answer_json(200, json!({ "agreementId": "agmt-1", "status": status }));
        assert_eq!(
            activated(adapter.activate(&aws_purchase).await),
            Err("This AWS Marketplace subscription is no longer active. Subscribe to OneUptime on AWS Marketplace again to continue.".to_string()),
            "{status}"
        );
    }
    // Active: what the agreement says goes onto the purchase.
    fake.answer_json(
        200,
        json!({ "agreementId": "agmt-1", "status": "ACTIVE", "proposalSummary": { "offerId": "offer-9" } }),
    );
    let active = activated(adapter.activate(&aws_purchase).await)?;
    assert_eq!(active.status, PurchaseStatus::Active);
    assert_eq!(active.facts.external_offer_id.as_deref(), Some("offer-9"));
    assert_eq!(active.facts.external_state.as_deref(), Some("ACTIVE"));
    let asked = fake.last().ok_or("a request")?;
    assert_eq!(
        asked.header("x-amz-target"),
        "AWSMPCommerceService_v20200301.DescribeAgreement"
    );
    assert_eq!(asked.json(), json!({ "agreementId": "agmt-1" }));
    // AWS not answering: not something the buyer can fix.
    fake.answer_json(503, json!({ "__type": "ServiceUnavailableException" }));
    let unreachable = activated(adapter.activate(&aws_purchase).await);
    assert!(
        unreachable.as_ref().is_err_and(|said| said
            .starts_with("unreachable: AWS Marketplace DescribeAgreement failed (HTTP 503")),
        "{unreachable:?}"
    );
    Ok(())
}

/// A Microsoft purchase waiting for its buyer is activated with its plan and quantity, which
/// is when Microsoft starts billing it; one already subscribed is not activated again; one
/// suspended, cancelled or gone is refused, saying what to do (`AzureMarketplaceAdapter.activate`).
#[tokio::test]
async fn a_microsoft_purchase_is_activated_as_its_buyer_sets_it_up() -> TestResult {
    let (api, entra) = (FakeMarketplace::default(), FakeMarketplace::default());
    let (adapter, _) = azure(&api, &entra).await?;
    entra.answer_json(
        200,
        json!({ "access_token": "entra-token", "expires_in": 3600 }),
    );
    let azure_purchase = purchase(CloudMarketplaceKind::Azure);
    let subscription = |status: &str| {
        json!({
            "id": "purchase-1",
            "offerId": "oneuptime-cloud",
            "planId": "pay-as-you-go",
            "quantity": 3,
            "saasSubscriptionStatus": status,
            "purchaser": { "emailId": "buyer@acme.test", "tenantId": "acme-tenant" },
        })
    };

    api.answer_json(200, subscription("PendingFulfillmentStart"));
    api.answer_json(200, json!({}));
    let active = activated(adapter.activate(&azure_purchase).await)?;
    assert_eq!(active.status, PurchaseStatus::Active);
    assert_eq!(active.facts.external_state.as_deref(), Some("Subscribed"));
    assert_eq!(
        active.facts.external_plan_id.as_deref(),
        Some("pay-as-you-go")
    );
    assert_eq!(
        active.facts.external_customer_id.as_deref(),
        Some("acme-tenant")
    );
    let seen = api.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[1].method, "POST");
    assert!(
        seen[1]
            .uri
            .starts_with("/api/saas/subscriptions/purchase-1/activate?api-version=2018-08-31"),
        "{}",
        seen[1].uri
    );
    assert_eq!(seen[1].header("authorization"), "Bearer entra-token");
    assert_eq!(
        seen[1].json(),
        json!({ "planId": "pay-as-you-go", "quantity": 3 })
    );

    // Already subscribed, or a status OneUptime has no word for: nothing to activate.
    for status in ["Subscribed", "NotStarted"] {
        api.clear();
        api.answer_json(200, subscription(status));
        let active = activated(adapter.activate(&azure_purchase).await)?;
        assert_eq!(active.status, PurchaseStatus::Active, "{status}");
        assert_eq!(api.seen().len(), 1, "{status}");
    }

    for (status, words) in [
        ("Suspended", "Microsoft has suspended this subscription, usually because a payment did not go through. Resolve it in the Azure portal, then try again."),
        ("Unsubscribed", "This subscription has been cancelled. Buy OneUptime again on Microsoft Marketplace to continue."),
    ] {
        api.answer_json(200, subscription(status));
        assert_eq!(activated(adapter.activate(&azure_purchase).await), Err(words.to_string()));
    }
    api.answer_json(404, json!({}));
    assert_eq!(
        activated(adapter.activate(&azure_purchase).await),
        Err("Microsoft no longer has this purchase. Open OneUptime from the Azure portal and select Configure account again.".to_string())
    );
    // Microsoft refuses the activation: not something the buyer can fix.
    api.answer_json(200, subscription("PendingFulfillmentStart"));
    api.answer_json(500, json!({ "message": "down" }));
    let unreachable = activated(adapter.activate(&azure_purchase).await);
    assert!(
        unreachable
            .as_ref()
            .is_err_and(|said| said
                .starts_with("unreachable: Microsoft Marketplace API request failed (POST")),
        "{unreachable:?}"
    );

    // A plan without seats activates with its plan alone; seats are sent as JSON numbers are.
    let api_origin = FakeMarketplace::default();
    let origin = api_origin.serve().await?;
    let client = AzureSaasApi::new(
        marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT),
        "tenant-of-the-offer",
        "fulfillment-app",
        "app-secret",
    )
    .with_origins(&origin, &entra.serve().await?);
    entra.answer_json(200, json!({ "access_token": "entra-token" }));
    client.activate("sub/one", None, None).await?;
    client.activate("sub-two", Some("seats"), Some(2.5)).await?;
    let seen = api_origin.seen();
    assert!(
        seen[0]
            .uri
            .starts_with("/api/saas/subscriptions/sub%2Fone/activate"),
        "{}",
        seen[0].uri
    );
    assert_eq!(seen[0].json(), json!({}));
    assert_eq!(
        seen[1].json(),
        json!({ "planId": "seats", "quantity": 2.5 })
    );
    Ok(())
}

/// A Google Cloud purchase is set up by approving the account's sign-up and every order of
/// this product waiting for approval; the order in force then bills it, read back with its
/// usage reporting ID (`GoogleCloudMarketplaceAdapter.activate`).
#[tokio::test]
async fn a_google_purchase_is_approved_as_its_buyer_sets_it_up() -> TestResult {
    let fake = FakeMarketplace::default();
    let adapter = google(&fake, "oneuptime-marketplace").await?;
    let google = google_purchase();
    let entitlement = |id: &str, state: &str, product: &str, created: &str| {
        json!({
            "name": format!("providers/oneuptime-marketplace/entitlements/{id}"),
            "account": "providers/oneuptime-marketplace/accounts/E-1234-ABCD",
            "state": state,
            "plan": "pay-as-you-go",
            "productExternalName": product,
            "usageReportingId": format!("project_number:{id}"),
            "createTime": created,
        })
    };
    fake.answer_json(
        200,
        json!({ "access_token": "ya29.token", "expires_in": 3599 }),
    );
    // The account's sign-up waits; so does its order of this product, beside an order of the
    // provider's other product.
    fake.answer_json(
        200,
        json!({ "name": "providers/oneuptime-marketplace/accounts/E-1234-ABCD", "state": "ACCOUNT_ACTIVE",
                "approvals": [{ "name": "signup", "state": "PENDING" }, { "name": "other" }] }),
    );
    fake.answer_json(200, json!({}));
    fake.answer_json(
        200,
        json!({ "entitlements": [
            entitlement("ent-new", "ENTITLEMENT_ACTIVATION_REQUESTED", GOOGLE_SERVICE, "2026-12-10T09:00:00Z"),
            entitlement("ent-k8s", "ENTITLEMENT_ACTIVATION_REQUESTED", "oneuptime-enterprise", "2026-12-11T09:00:00Z"),
        ] }),
    );
    fake.answer_json(200, json!({}));
    let active = activated(adapter.activate(&google).await)?;
    assert_eq!(active.status, PurchaseStatus::Active);
    assert_eq!(
        active.facts.external_entitlement_id.as_deref(),
        Some("ent-new")
    );
    assert_eq!(
        active.facts.usage_reporting_id.as_deref(),
        Some("project_number:ent-new")
    );
    assert_eq!(
        active.facts.external_state.as_deref(),
        Some("ENTITLEMENT_ACTIVE")
    );
    let asked: Vec<(String, String, Value)> = fake
        .seen()
        .iter()
        .skip(1)
        .map(|seen| (seen.method.clone(), seen.uri.clone(), seen.json()))
        .collect();
    assert_eq!(
        asked,
        vec![
            ("GET".to_string(), "/procurement/v1/providers/oneuptime-marketplace/accounts/E-1234-ABCD".to_string(), Value::Null),
            ("POST".to_string(), "/procurement/v1/providers/oneuptime-marketplace/accounts/E-1234-ABCD:approve".to_string(), json!({ "approvalName": "signup" })),
            ("GET".to_string(), "/procurement/v1/providers/oneuptime-marketplace/entitlements?filter=account%3DE-1234-ABCD".to_string(), Value::Null),
            ("POST".to_string(), "/procurement/v1/providers/oneuptime-marketplace/entitlements/ent-new:approve".to_string(), json!({})),
        ]
    );

    // Approved meanwhile: Google refuses the approval (400), and reading the order shows it
    // needs nothing more. An account approved already is not approved again.
    fake.clear();
    let approved = json!({ "approvals": [{ "name": "signup", "state": "APPROVED" }] });
    fake.answer_json(200, approved.clone());
    fake.answer_json(
        200,
        json!({ "entitlements": [entitlement("ent-new", "ENTITLEMENT_ACTIVATION_REQUESTED", GOOGLE_SERVICE, "2026-12-10T09:00:00Z")] }),
    );
    fake.answer_json(
        400,
        json!({ "error": { "code": 400, "status": "FAILED_PRECONDITION" } }),
    );
    fake.answer_json(
        200,
        entitlement(
            "ent-new",
            "ENTITLEMENT_ACTIVE",
            GOOGLE_SERVICE,
            "2026-12-10T09:00:00Z",
        ),
    );
    assert_eq!(
        activated(adapter.activate(&google).await)?.status,
        PurchaseStatus::Active
    );
    assert_eq!(fake.seen().len(), 4);

    // An approval refused while the order still waits, or for an order Google no longer has,
    // and one Google cannot answer: not something the buyer can fix.
    for (refused, read) in [
        (
            (400, json!({})),
            Some((
                200,
                entitlement(
                    "ent-new",
                    "ENTITLEMENT_ACTIVATION_REQUESTED",
                    GOOGLE_SERVICE,
                    "x",
                ),
            )),
        ),
        ((400, json!({})), Some((404, json!({})))),
        ((503, json!({})), None),
    ] {
        fake.answer_json(200, approved.clone());
        fake.answer_json(
            200,
            json!({ "entitlements": [entitlement("ent-new", "ENTITLEMENT_ACTIVATION_REQUESTED", GOOGLE_SERVICE, "x")] }),
        );
        fake.answer_json(refused.0, refused.1);
        if let Some((status, body)) = read {
            fake.answer_json(status, body);
        }
        let failed = activated(adapter.activate(&google).await);
        assert!(
            failed.as_ref().is_err_and(
                |said| said.starts_with("unreachable: Google Cloud API request failed (POST")
            ),
            "{failed:?}"
        );
    }

    // No order yet, or the one in force ended: refused, saying what to do.
    fake.answer_json(200, approved.clone());
    fake.answer_json(200, json!({ "entitlements": [] }));
    assert_eq!(
        activated(adapter.activate(&google).await),
        Err("Google Cloud has not finished creating your order yet. Wait a minute, then reload this page.".to_string())
    );
    fake.answer_json(200, approved.clone());
    fake.answer_json(
        200,
        json!({ "entitlements": [entitlement("ent-old", "ENTITLEMENT_CANCELLED", GOOGLE_SERVICE, "x")] }),
    );
    assert_eq!(
        activated(adapter.activate(&google).await),
        Err("This Google Cloud Marketplace order is no longer active. Buy OneUptime again on Google Cloud Marketplace to continue.".to_string())
    );
    // An account Google no longer has.
    fake.answer_json(404, json!({}));
    assert_eq!(
        activated(adapter.activate(&google).await),
        Err("Google Cloud no longer has this purchase. Open OneUptime from Google Cloud Marketplace again.".to_string())
    );
    // Google not answering the account read: asked again later, nothing refused.
    fake.answer_json(500, json!({}));
    let unread = activated(adapter.activate(&google).await);
    assert!(
        unread.as_ref().is_err_and(
            |said| said.starts_with("unreachable: Google Cloud API request failed (GET")
        ),
        "{unread:?}"
    );
    // An account ID that is not Google's is never put into a path.
    let stray = MarketplacePurchase {
        external_subscription_id: "../accounts/other".to_string(),
        ..google_purchase()
    };
    let calls = fake.seen().len();
    assert_eq!(
        activated(adapter.activate(&stray).await),
        Err("unreachable: Not a Google Cloud Marketplace account ID.".to_string())
    );
    assert_eq!(fake.seen().len(), calls);
    Ok(())
}

/// A Vercel resource is active from the moment Vercel provisions it.
#[tokio::test]
async fn a_vercel_resource_is_active_as_provisioned() -> TestResult {
    let active = activated(
        VercelMarketplaceAdapter
            .activate(&purchase(CloudMarketplaceKind::Vercel))
            .await,
    )?;
    assert_eq!(active.status, PurchaseStatus::Active);
    assert_eq!(active.facts, MarketplacePurchaseFacts::default());
    Ok(())
}
