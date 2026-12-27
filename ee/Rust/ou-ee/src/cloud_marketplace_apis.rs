//! The seller APIs OneUptime Cloud calls on AWS Marketplace and Microsoft
//! Marketplace (`ee/Server/CloudMarketplace/AWS/AwsMarketplaceAPI.ts`,
//! `Azure/AzureMarketplaceAPI.ts`): AWS's Metering and Agreement services,
//! signed with the seller account's keys, and Microsoft's SaaS fulfillment and
//! metering APIs, as the offer's single-tenant Entra app. Google Cloud's are in
//! [`crate::marketplace_api::GoogleCloudMarketplaceApi`].

use crate::marketplace_api::{
    is_retryable_status, is_success, parse_json_object, read_aws_error_type, send_aws_json_request,
    send_marketplace_request, summarize, AwsSigningKey, MarketplaceApiError,
    MarketplaceHttpResponse,
};
use crate::marketplace_clients::AZURE_MARKETPLACE_API_RESOURCE_ID;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_notifications::email_providers::encode_uri_component;
use parking_lot::Mutex;
use reqwest::{Client, Method};
use serde_json::{json, Map, Value};
use std::fmt;

/// AWS's global Metering Service, served from us-east-1.
pub const AWS_METERING_ORIGIN: &str = "https://metering.marketplace.us-east-1.amazonaws.com";
/// AWS's Agreement Service.
pub const AWS_AGREEMENT_ORIGIN: &str = "https://agreement-marketplace.us-east-1.amazonaws.com";
const AWS_REGION: &str = "us-east-1";
const AWS_SIGNING_SERVICE: &str = "aws-marketplace";

/// Microsoft Marketplace's API.
pub const AZURE_MARKETPLACE_API_ORIGIN: &str = "https://marketplaceapi.microsoft.com";
/// Microsoft Entra's token endpoint.
pub const AZURE_LOGIN_ORIGIN: &str = "https://login.microsoftonline.com";
const AZURE_API_VERSION: &str = "2018-08-31";
const TOKEN_EXPIRY_SLACK_MS: i64 = 120_000;

// ============================================================================
// AWS Marketplace (`AwsMarketplaceAPI`)
// ============================================================================

/// An agreement, as `DescribeAgreement` answers it (`AwsAgreement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsAgreement {
    /// Its ID.
    pub agreement_id: String,
    /// `ACTIVE`, `CANCELLED`, `EXPIRED`...
    pub status: String,
    /// The buyer's AWS account.
    pub acceptor_account_id: Option<String>,
    /// The offer accepted.
    pub offer_id: Option<String>,
}

/// One usage record for `BatchMeterUsage` (`AwsUsageRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsUsageRecord {
    /// The buyer's AWS account.
    pub customer_aws_account_id: String,
    /// The license the usage is metered against.
    pub license_arn: String,
    /// The dimension.
    pub dimension: String,
    /// How much.
    pub quantity: u64,
    /// When.
    pub timestamp: DateTime<Utc>,
}

/// One record's fate (`AwsUsageRecordResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsUsageRecordResult {
    /// `Success`, `CustomerNotSubscribed`, `DuplicateRecord`, or `Unprocessed`.
    pub status: String,
    /// AWS's ID for the record.
    pub metering_record_id: Option<String>,
}

/// The AWS Marketplace APIs a SaaS product calls, as the seller account that
/// publishes it (`AwsMarketplaceAPI`). JSON-RPC, one POST per call, signed with
/// Signature Version 4 for us-east-1.
pub struct AwsSellerApi {
    http: Client,
    access_key_id: String,
    secret_access_key: String,
    metering_origin: String,
    agreement_origin: String,
}

/// Never prints the secret key.
impl fmt::Debug for AwsSellerApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsSellerApi")
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

impl AwsSellerApi {
    /// The seller account's client, signing with its keys.
    pub fn new(
        http: Client,
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
    ) -> Self {
        Self {
            http,
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            metering_origin: AWS_METERING_ORIGIN.to_string(),
            agreement_origin: AWS_AGREEMENT_ORIGIN.to_string(),
        }
    }

    /// The same client, sending both services' calls to `origin` (tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_origin(mut self, origin: impl Into<String>) -> Self {
        let origin = origin.into().trim_end_matches('/').to_string();
        self.metering_origin = origin.clone();
        self.agreement_origin = origin;
        self
    }

    /// The agreement, `None` when AWS has no such one (`describeAgreement`).
    pub async fn describe_agreement(
        &self,
        agreement_id: &str,
    ) -> Result<Option<AwsAgreement>, MarketplaceApiError> {
        let answer = self
            .call(
                &self.agreement_origin,
                "AWSMPCommerceService_v20200301",
                "application/x-amz-json-1.0",
                "DescribeAgreement",
                &json!({ "agreementId": agreement_id }),
            )
            .await;
        let body = match answer {
            Ok(body) => body,
            Err(err) if err.is_not_found() || err.message.contains("ResourceNotFound") => {
                return Ok(None)
            }
            Err(err) => return Err(err),
        };
        let nested = |key: &str, field: &str| {
            body.get(key)
                .and_then(|value| value.get(field))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        Ok(Some(AwsAgreement {
            agreement_id: body
                .get("agreementId")
                .and_then(Value::as_str)
                .unwrap_or(agreement_id)
                .to_string(),
            status: body
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            acceptor_account_id: nested("acceptor", "accountId"),
            offer_id: nested("proposalSummary", "offerId"),
        }))
    }

    /// One `BatchMeterUsage` call (`batchMeterUsage`): records name the license and
    /// the buyer's account, and no product code. Records AWS could not process
    /// come back `Unprocessed`, to be sent again.
    pub async fn batch_meter_usage(
        &self,
        records: &[AwsUsageRecord],
    ) -> Result<Vec<AwsUsageRecordResult>, MarketplaceApiError> {
        let usage_records: Vec<Value> = records
            .iter()
            .map(|record| {
                json!({
                    "CustomerAWSAccountId": record.customer_aws_account_id,
                    "LicenseArn": record.license_arn,
                    "Dimension": record.dimension,
                    "Quantity": record.quantity,
                    "Timestamp": record.timestamp.timestamp(),
                })
            })
            .collect();
        let body = self
            .call(
                &self.metering_origin,
                "AWSMPMeteringService",
                "application/x-amz-json-1.1",
                "BatchMeterUsage",
                &json!({ "UsageRecords": usage_records }),
            )
            .await?;
        let mut results: Vec<AwsUsageRecordResult> = body
            .get("Results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .map(|result| AwsUsageRecordResult {
                status: result
                    .get("Status")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                metering_record_id: result
                    .get("MeteringRecordId")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
            .collect();
        let unprocessed = body
            .get("UnprocessedRecords")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        results.extend((0..unprocessed).map(|_| AwsUsageRecordResult {
            status: "Unprocessed".to_string(),
            metering_record_id: None,
        }));
        Ok(results)
    }

    async fn call(
        &self,
        origin: &str,
        target_prefix: &str,
        content_type: &str,
        operation: &str,
        payload: &Value,
    ) -> Result<Map<String, Value>, MarketplaceApiError> {
        let response = send_aws_json_request(
            &self.http,
            &format!("{origin}/"),
            &format!("{target_prefix}.{operation}"),
            content_type,
            payload,
            AwsSigningKey {
                access_key_id: &self.access_key_id,
                secret_access_key: &self.secret_access_key,
                session_token: None,
            },
            AWS_REGION,
            AWS_SIGNING_SERVICE,
            Utc::now(),
        )
        .await
        .map_err(|reason| {
            MarketplaceApiError::new(
                format!("AWS Marketplace {operation} request failed: {reason}"),
                None,
                true,
            )
        })?;
        if !is_success(response.status) {
            let error_type = read_aws_error_type(&response.body);
            let named = if error_type.is_empty() {
                String::new()
            } else {
                format!(", {error_type}")
            };
            let retryable = is_retryable_status(response.status)
                || matches!(
                    error_type.as_str(),
                    "ThrottlingException" | "InternalServiceErrorException"
                );
            return Err(MarketplaceApiError::new(
                format!(
                    "AWS Marketplace {operation} failed (HTTP {}{named}): {}",
                    response.status,
                    summarize(&response.body)
                ),
                Some(response.status),
                retryable,
            )
            .with_body(response.body));
        }
        Ok(parse_json_object(&response.body).unwrap_or_default())
    }
}

// ============================================================================
// Microsoft Marketplace (`AzureMarketplaceAPI`)
// ============================================================================

/// The buyer or the purchaser of a SaaS subscription (`AzureMarketplaceParty`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AzureMarketplaceParty {
    /// Their email.
    pub email_id: Option<String>,
    /// Their Entra tenant.
    pub tenant_id: Option<String>,
    /// Their object.
    pub object_id: Option<String>,
}

/// A SaaS subscription, as Microsoft answers it (`AzureSaasSubscription`).
#[derive(Debug, Clone, PartialEq)]
pub struct AzureSaasSubscription {
    /// Its GUID.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// The offer.
    pub offer_id: Option<String>,
    /// The plan.
    pub plan_id: Option<String>,
    /// How many seats, when the plan sells them.
    pub quantity: Option<f64>,
    /// `PendingFulfillmentStart`, `Subscribed`, `Suspended` or `Unsubscribed`.
    pub status: String,
    /// Who uses it.
    pub beneficiary: AzureMarketplaceParty,
    /// Who bought it.
    pub purchaser: AzureMarketplaceParty,
    /// Whether it is a free trial.
    pub is_free_trial: bool,
    /// Whether it is a test purchase.
    pub is_test: bool,
    /// Its term.
    pub term_start_date: Option<String>,
    /// Its term's end.
    pub term_end_date: Option<String>,
    /// Its term's unit.
    pub term_unit: Option<String>,
    /// Whether it renews.
    pub auto_renew: Option<bool>,
}

/// An operation on a SaaS subscription - a plan or quantity change, a suspension, a
/// reinstatement, an unsubscription - as Microsoft has it (`AzureOperation`).
#[derive(Debug, Clone, PartialEq)]
pub struct AzureOperation {
    /// Its ID.
    pub id: String,
    /// The subscription it changes.
    pub subscription_id: String,
    /// `ChangePlan`, `ChangeQuantity`, `Reinstate`, `Suspend`, `Unsubscribe`...
    pub action: String,
    /// `InProgress` while Microsoft waits for the publisher to accept it, `Succeeded`...
    pub status: String,
    /// The plan it changes to.
    pub plan_id: Option<String>,
    /// The quantity it changes to.
    pub quantity: Option<f64>,
}

/// One usage event for `batchUsageEvent` (`AzureUsageEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureSaasUsageEvent {
    /// The SaaS subscription.
    pub resource_id: String,
    /// How much.
    pub quantity: u64,
    /// The dimension.
    pub dimension: String,
    /// The hour.
    pub effective_start_time: DateTime<Utc>,
    /// The subscription's plan.
    pub plan_id: String,
}

/// The event Microsoft kept for a subscription, dimension and hour (`AzureAcceptedUsageEvent`).
#[derive(Debug, Clone, PartialEq)]
pub struct AzureAcceptedUsageEvent {
    /// Its ID.
    pub usage_event_id: Option<String>,
    /// Its quantity.
    pub quantity: Option<f64>,
}

/// One event's fate (`AzureUsageEventResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct AzureSaasUsageEventResult {
    /// `Accepted`, `Duplicate`, `Expired`, `ResourceNotActive`...
    pub status: String,
    /// Its ID.
    pub usage_event_id: Option<String>,
    /// The error's code.
    pub error_code: Option<String>,
    /// With `Duplicate`: the event Microsoft already has for that hour.
    pub accepted_event: Option<AzureAcceptedUsageEvent>,
}

/// Microsoft Marketplace's SaaS fulfillment and metering APIs (version 2), as the
/// offer's single-tenant Entra app, with a client-credentials token for the
/// marketplace API's own resource (`AzureMarketplaceAPI`).
pub struct AzureSaasApi {
    http: Client,
    tenant_id: String,
    client_id: String,
    client_secret: String,
    api_origin: String,
    login_origin: String,
    token: Mutex<Option<(String, i64)>>,
}

/// Never prints the client secret or the token.
impl fmt::Debug for AzureSaasApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AzureSaasApi")
            .field("tenant_id", &self.tenant_id)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

/// A count of seats as JSON writes a JavaScript number: a whole one without a fraction.
fn seats(quantity: f64) -> Value {
    if quantity.fract() == 0.0 && quantity.abs() < 1e15 {
        json!(quantity as i64)
    } else {
        json!(quantity)
    }
}

/// A trimmed, non-empty string field.
fn trimmed(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

impl AzureSaasApi {
    /// The fulfillment app's client.
    pub fn new(
        http: Client,
        tenant_id: impl Into<String>,
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
    ) -> Self {
        Self {
            http,
            tenant_id: tenant_id.into(),
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            api_origin: AZURE_MARKETPLACE_API_ORIGIN.to_string(),
            login_origin: AZURE_LOGIN_ORIGIN.to_string(),
            token: Mutex::new(None),
        }
    }

    /// The same client, sending to `api_origin` and asking `login_origin` for tokens (tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_origins(mut self, api_origin: &str, login_origin: &str) -> Self {
        self.api_origin = api_origin.trim_end_matches('/').to_string();
        self.login_origin = login_origin.trim_end_matches('/').to_string();
        self
    }

    /// A party (`parseParty`).
    pub fn parse_party(raw: Option<&Value>) -> AzureMarketplaceParty {
        let party = raw.and_then(Value::as_object).cloned().unwrap_or_default();
        AzureMarketplaceParty {
            email_id: trimmed(&party, "emailId"),
            tenant_id: trimmed(&party, "tenantId"),
            object_id: trimmed(&party, "objectId"),
        }
    }

    /// A SaaS subscription, `None` without an ID (`parseSubscription`).
    pub fn parse_subscription(raw: &Map<String, Value>) -> Option<AzureSaasSubscription> {
        let id = raw
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())?
            .to_string();
        let term = raw
            .get("term")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let read_term = |key: &str| {
            term.get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        Some(AzureSaasSubscription {
            id,
            name: trimmed(raw, "name").or_else(|| trimmed(raw, "subscriptionName")),
            offer_id: trimmed(raw, "offerId"),
            plan_id: trimmed(raw, "planId"),
            quantity: raw
                .get("quantity")
                .and_then(crate::marketplace_api::number_of)
                .filter(|quantity| quantity.is_finite() && *quantity > 0.0),
            // Microsoft's own examples pad this value with spaces.
            status: trimmed(raw, "saasSubscriptionStatus").unwrap_or_default(),
            beneficiary: Self::parse_party(raw.get("beneficiary")),
            purchaser: Self::parse_party(raw.get("purchaser")),
            is_free_trial: raw.get("isFreeTrial") == Some(&Value::Bool(true)),
            is_test: raw.get("isTest") == Some(&Value::Bool(true)),
            term_start_date: read_term("startDate"),
            term_end_date: read_term("endDate"),
            term_unit: read_term("termUnit"),
            auto_renew: raw.get("autoRenew").and_then(Value::as_bool),
        })
    }

    /// The subscription, `None` when Microsoft has no such one (`getSubscription`).
    pub async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<Option<AzureSaasSubscription>, MarketplaceApiError> {
        let url = format!(
            "{}/api/saas/subscriptions/{}",
            self.api_origin,
            encode_uri_component(subscription_id)
        );
        match self.call(Method::GET, &url, None).await {
            Ok(body) => Ok(Self::parse_subscription(&body)),
            Err(err) if err.is_not_found() => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Activates a subscription its buyer has set up, which is when Microsoft starts
    /// billing it (`activate`): with its plan and quantity, where it has them.
    pub async fn activate(
        &self,
        subscription_id: &str,
        plan_id: Option<&str>,
        quantity: Option<f64>,
    ) -> Result<(), MarketplaceApiError> {
        let url = format!(
            "{}/api/saas/subscriptions/{}/activate",
            self.api_origin,
            encode_uri_component(subscription_id)
        );
        let mut body = Map::new();
        if let Some(plan_id) = plan_id {
            body.insert("planId".to_string(), json!(plan_id));
        }
        if let Some(quantity) = quantity {
            body.insert("quantity".to_string(), seats(quantity));
        }
        self.call(Method::POST, &url, Some(&Value::Object(body)))
            .await
            .map(|_| ())
    }

    /// The operation, `None` when Microsoft has no such one (`getOperation`).
    pub async fn get_operation(
        &self,
        subscription_id: &str,
        operation_id: &str,
    ) -> Result<Option<AzureOperation>, MarketplaceApiError> {
        let url = self.operation_url(subscription_id, operation_id);
        let body = match self.call(Method::GET, &url, None).await {
            Ok(body) => body,
            Err(err) if err.is_not_found() => return Ok(None),
            Err(err) => return Err(err),
        };
        // Microsoft's own example has the key as "id  "; read whichever is there.
        let id = body.iter().find(|(key, _)| key.trim() == "id").map_or_else(
            || operation_id.to_string(),
            |(_, id)| match id {
                Value::String(id) => id.clone(),
                other => other.to_string(),
            },
        );
        let text = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_string);
        Ok(Some(AzureOperation {
            id,
            subscription_id: text("subscriptionId").unwrap_or_else(|| subscription_id.to_string()),
            action: text("action").unwrap_or_default(),
            status: text("status").unwrap_or_default(),
            plan_id: text("planId"),
            quantity: body
                .get("quantity")
                .and_then(crate::marketplace_api::number_of)
                .filter(|quantity| quantity.is_finite() && *quantity > 0.0),
        }))
    }

    /// Accepts (`Success`) or refuses (`Failure`) a plan change, a quantity change or a
    /// reinstatement Microsoft waits on (`updateOperation`).
    pub async fn update_operation(
        &self,
        subscription_id: &str,
        operation_id: &str,
        status: &str,
    ) -> Result<(), MarketplaceApiError> {
        let url = self.operation_url(subscription_id, operation_id);
        self.call(Method::PATCH, &url, Some(&json!({ "status": status })))
            .await
            .map(|_| ())
    }

    fn operation_url(&self, subscription_id: &str, operation_id: &str) -> String {
        format!(
            "{}/api/saas/subscriptions/{}/operations/{}",
            self.api_origin,
            encode_uri_component(subscription_id),
            encode_uri_component(operation_id)
        )
    }

    /// Usage events, each with its own status: a 200 does not mean every event
    /// was taken (`reportUsageEvents`).
    pub async fn report_usage_events(
        &self,
        events: &[AzureSaasUsageEvent],
    ) -> Result<Vec<AzureSaasUsageEventResult>, MarketplaceApiError> {
        let request: Vec<Value> = events
            .iter()
            .map(|event| {
                json!({
                    "resourceId": event.resource_id,
                    "quantity": event.quantity,
                    "dimension": event.dimension,
                    // Microsoft's examples write the time without milliseconds.
                    "effectiveStartTime": event.effective_start_time.to_rfc3339_opts(SecondsFormat::Secs, true),
                    "planId": event.plan_id,
                })
            })
            .collect();
        let url = format!("{}/api/batchUsageEvent", self.api_origin);
        let body = self
            .call(Method::POST, &url, Some(&json!({ "request": request })))
            .await?;
        Ok(body
            .get("result")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .map(|result| {
                let error = result.get("error").and_then(Value::as_object);
                let accepted = error
                    .and_then(|error| error.get("additionalInfo"))
                    .and_then(Value::as_object)
                    .and_then(|info| info.get("acceptedMessage"))
                    .and_then(Value::as_object);
                AzureSaasUsageEventResult {
                    status: result
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    usage_event_id: result
                        .get("usageEventId")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    error_code: error
                        .and_then(|error| error.get("code"))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    accepted_event: accepted.map(|message| AzureAcceptedUsageEvent {
                        usage_event_id: message
                            .get("usageEventId")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        quantity: message
                            .get("quantity")
                            .filter(|quantity| !quantity.is_null())
                            .and_then(crate::marketplace_api::number_of),
                    }),
                }
            })
            .collect())
    }

    async fn call(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<Map<String, Value>, MarketplaceApiError> {
        let response = self.call_once(method.clone(), url, body).await?;
        let response = if response.status == 401 {
            *self.token.lock() = None;
            self.call_once(method.clone(), url, body).await?
        } else {
            response
        };
        if !is_success(response.status) {
            return Err(MarketplaceApiError::new(
                format!(
                    "Microsoft Marketplace API request failed ({method} {url}, HTTP {}): {}",
                    response.status,
                    summarize(&response.body)
                ),
                Some(response.status),
                is_retryable_status(response.status),
            )
            .with_body(response.body));
        }
        Ok(parse_json_object(&response.body).unwrap_or_default())
    }

    async fn call_once(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<MarketplaceHttpResponse, MarketplaceApiError> {
        let access_token = self.access_token().await?;
        let separator = if url.contains('?') { '&' } else { '?' };
        let mut request = self
            .http
            .request(
                method.clone(),
                format!("{url}{separator}api-version={AZURE_API_VERSION}"),
            )
            .header("Authorization", format!("Bearer {access_token}"))
            .header("Content-Type", "application/json")
            // Lets Microsoft support find this call in their logs.
            .header("x-ms-requestid", uuid::Uuid::new_v4().to_string());
        if let Some(body) = body {
            request = request.body(body.to_string());
        }
        send_marketplace_request(request).await.map_err(|reason| {
            MarketplaceApiError::new(
                format!("Microsoft Marketplace API request failed ({method} {url}): {reason}"),
                None,
                true,
            )
        })
    }

    async fn access_token(&self) -> Result<String, MarketplaceApiError> {
        let now_ms = Utc::now().timestamp_millis();
        let kept = self.token.lock().clone();
        let fresh = kept.filter(|(_, ends_at_ms)| now_ms < ends_at_ms - TOKEN_EXPIRY_SLACK_MS);
        if let Some((token, _)) = fresh {
            return Ok(token);
        }
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "client_credentials")
            .append_pair("client_id", &self.client_id)
            .append_pair("client_secret", &self.client_secret)
            .append_pair(
                "scope",
                &format!("{AZURE_MARKETPLACE_API_RESOURCE_ID}/.default"),
            )
            .finish();
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            self.login_origin,
            encode_uri_component(&self.tenant_id)
        );
        let request = self
            .http
            .post(url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form);
        let response = send_marketplace_request(request).await.map_err(|reason| {
            MarketplaceApiError::new(
                format!("Could not get a Microsoft Entra access token: {reason}"),
                None,
                true,
            )
        })?;
        let body = parse_json_object(&response.body).unwrap_or_default();
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty());
        let (true, Some(token)) = (is_success(response.status), token) else {
            let said = |key: &str| {
                body.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let description: String = said("error_description").chars().take(200).collect();
            return Err(MarketplaceApiError::new(
                format!(
                    "Could not get a Microsoft Entra access token (HTTP {}): {} {description}",
                    response.status,
                    said("error")
                ),
                Some(response.status),
                is_retryable_status(response.status),
            ));
        };
        let expires_in = body
            .get("expires_in")
            .and_then(crate::marketplace_api::number_of)
            .filter(|seconds| *seconds > 0.0)
            .unwrap_or(3600.0);
        // Seconds to milliseconds: an hour is far inside i64.
        let expires_at_ms = now_ms + (expires_in * 1000.0) as i64;
        *self.token.lock() = Some((token.to_string(), expires_at_ms));
        Ok(token.to_string())
    }
}
