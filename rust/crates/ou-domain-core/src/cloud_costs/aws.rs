//! What an AWS account costs per day, from Cost Explorer (Node's `Aws/AwsCosts.ts` and the
//! AWS connector's `readCosts`).
//!
//! Cost Explorer `GetCostAndUsage` (AWS JSON 1.1, target
//! `AWSInsightsIndexService.GetCostAndUsage`, in us-east-1 - cn-northwest-1 for China), twice
//! for a window: billed (`UnblendedCost`) and amortized (`AmortizedCost`) from a request that
//! leaves credits and refunds out, and net (`NetAmortizedCost`) from one that counts them - by
//! service and Region for one account, by account and service from an organization's
//! management account, one call for every account. Cost Explorer charges $0.01 a request, so a
//! read asks for its window twice, a few pages at most, and only twice a day.
//!
//! An organization's accounts are listed from its management account once a day (AWS
//! Organizations `ListAccounts`, Node's `AwsOrganizations.ts`) and kept in the read state.
//!
//! GovCloud accounts are billed through a standard account, whose Cost Explorer reads them:
//! there is nothing to read in the GovCloud partition.
//!
//! A connection whose Costs per resource setting is on has the costs of each resource laid over
//! those figures, read once a day ([`super::aws_resources`]).

use super::accounts::TaggedResource;
use super::aws_resources::{self, Places, ResourceCostAsk};
use super::days_to_read::is_for_its_own_costs;
use super::records::{
    AccountOutcome, CostRecord, CostState, CostsRead, ReadBudget, ReadError, Window,
    BUDGET_SPENT_MESSAGE, CLOUD_COST_DEFAULT_CURRENCY, CLOUD_MAX_ORGANIZATION_ACCOUNTS,
};
use crate::cloud_budgets::words::to_day;
use crate::cloud_savings::aws::{caller_identity, error_code, error_message, sign_in, AwsKeys};
use crate::cloud_savings::cloud::{scrub, split_list, CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_model_hooks::js;
use percent_encoding::utf8_percent_encode;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

const PROVIDER_TITLE: &str = "AWS";
const COST_TARGET: &str = "AWSInsightsIndexService.GetCostAndUsage";
const ORGANIZATIONS_TARGET: &str = "AWSOrganizationsV20161128.ListAccounts";

/// Pages of one window at most: each is $0.01 (`AWS_COST_MAX_PAGES`).
pub const AWS_COST_MAX_PAGES: usize = 10;
/// Pages of an organization's accounts at most.
const ORGANIZATION_MAX_PAGES: usize = 50;
/// The most accounts of an organization one connection reads (`AWS_MAX_ORGANIZATION_ACCOUNTS`).
pub const AWS_MAX_ORGANIZATION_ACCOUNTS: usize = CLOUD_MAX_ORGANIZATION_ACCOUNTS;

/// Cost Explorer's metric of each basis.
pub const AWS_BILLED_METRIC: &str = "UnblendedCost";
/// Amortized.
pub const AWS_AMORTIZED_METRIC: &str = "AmortizedCost";
/// Net.
pub const AWS_NET_METRIC: &str = "NetAmortizedCost";

/// The setting that reads what each resource costs (`RESOURCE_COSTS_FIELD_KEY`).
pub const RESOURCE_COSTS_FIELD_KEY: &str = "resourceCosts";

/// The error codes that mean the credential or its signature was refused (the same as the
/// savings changes').
const AUTHENTICATION_CODES: [&str; 12] = [
    "UnrecognizedClientException",
    "InvalidClientTokenId",
    "InvalidSignatureException",
    "SignatureDoesNotMatch",
    "IncompleteSignature",
    "IncompleteSignatureException",
    "ExpiredToken",
    "ExpiredTokenException",
    "MissingAuthenticationToken",
    "MissingAuthenticationTokenException",
    "RequestExpired",
    "AuthFailure",
];

const PERMISSION_CODES: [&str; 4] = [
    "AccessDenied",
    "AccessDeniedException",
    "UnauthorizedOperation",
    "AuthorizationError",
];

const THROTTLING_CODES: [&str; 8] = [
    "Throttling",
    "ThrottlingException",
    "ThrottledException",
    "RequestThrottledException",
    "TooManyRequestsException",
    "LimitExceededException",
    "RequestLimitExceeded",
    "SlowDown",
];

const TRANSIENT_CODES: [&str; 7] = [
    "RequestTimeout",
    "RequestTimeoutException",
    "InternalError",
    "InternalFailure",
    "ServiceUnavailable",
    "InternalServerException",
    "InternalServiceException",
];

/// `getAwsPartition`.
pub(crate) fn partition(region: &str) -> &'static str {
    let region = region.trim().to_lowercase();
    if region.starts_with("cn-") {
        "aws-cn"
    } else if region.starts_with("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    }
}

/// The partition the connection's Regions are in: its first Region's.
fn connection_partition(settings: &ConnectionSettings) -> &'static str {
    let first = split_list(&settings.config_text("regions"))
        .into_iter()
        .next()
        .unwrap_or_default();
    partition(&first)
}

/// The home Region of the connection's partition, where STS is asked who a key is.
pub(crate) fn sts_region(settings: &ConnectionSettings) -> &'static str {
    match connection_partition(settings) {
        "aws-cn" => "cn-north-1",
        "aws-us-gov" => "us-gov-west-1",
        _ => "us-east-1",
    }
}

/// `getAwsCostRegion`: where Cost Explorer answers for the partition; `None` for GovCloud.
pub fn cost_region(settings: &ConnectionSettings) -> Option<&'static str> {
    match connection_partition(settings) {
        "aws-us-gov" => None,
        "aws-cn" => Some("cn-northwest-1"),
        _ => Some("us-east-1"),
    }
}

/// `getAwsOrganizationsRegion`.
pub(crate) fn organizations_region(settings: &ConnectionSettings) -> &'static str {
    match connection_partition(settings) {
        "aws-us-gov" => "us-gov-west-1",
        "aws-cn" => "cn-northwest-1",
        _ => "us-east-1",
    }
}

fn is_role(settings: &ConnectionSettings) -> bool {
    settings.config_text("authMethod") != "aws-access-key"
}

/// Whether the connection reads every account of an AWS Organization.
pub fn is_organization(settings: &ConnectionSettings) -> bool {
    settings.config_text("readScope") == "organization" && is_role(settings)
}

/// Whether the connection reads what each resource costs (its Costs per resource setting).
pub fn is_resource_costs_on(settings: &ConnectionSettings) -> bool {
    settings.config_text(RESOURCE_COSTS_FIELD_KEY) == "on"
}

/// One AWS JSON API call's failure, with the code AWS named, said of `provider_title`.
fn classify(
    provider_title: &str,
    step: &str,
    status: u16,
    body: &str,
    secrets: &[&str],
) -> CloudError {
    let code = error_code(body);
    let message = error_message(body);
    let detail = if !message.is_empty() {
        if code.is_empty() {
            message
        } else {
            format!("{code}: {message}")
        }
    } else if !code.is_empty() {
        code.clone()
    } else {
        body.chars().take(500).collect()
    };
    let mut error = CloudError::from_status(
        scrub(
            &format!("{provider_title} {step} failed with HTTP {status}: {detail}"),
            secrets,
        ),
        status,
        scrub(body, secrets),
    );
    if AUTHENTICATION_CODES.contains(&code.as_str()) {
        error.kind = FailureKind::Authentication;
    } else if PERMISSION_CODES.contains(&code.as_str()) {
        error.kind = FailureKind::Permission;
    } else if THROTTLING_CODES.contains(&code.as_str()) {
        error.kind = FailureKind::RateLimited;
    }
    error
}

/// Which AWS JSON operation is called, where, and what the person reads if it fails.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JsonCall<'a> {
    pub(crate) service: &'a str,
    pub(crate) region: &'a str,
    pub(crate) target: &'a str,
    pub(crate) step: &'a str,
    /// The protocol's version: "1.1" (Cost Explorer, Organizations) or "1.0" (CloudWatch).
    pub(crate) json_version: &'a str,
    /// Who a failure is said of: "AWS", "Amazon CloudWatch".
    pub(crate) provider_title: &'a str,
}

impl<'a> JsonCall<'a> {
    /// An AWS JSON 1.1 call, its failures said of AWS.
    pub(crate) fn v1_1(service: &'a str, region: &'a str, target: &'a str, step: &'a str) -> Self {
        Self {
            service,
            region,
            target,
            step,
            json_version: "1.1",
            provider_title: PROVIDER_TITLE,
        }
    }
}

/// A call of an AWS JSON API (`sendAwsRequest`): signed when it is sent, every try a request
/// of the read's budget, sent again when AWS asks to slow down or fails for now.
pub(crate) async fn send_json(
    clouds: &Clouds,
    keys: &AwsKeys,
    call: JsonCall<'_>,
    body: &Value,
    budget: &ReadBudget,
) -> Result<Value, ReadError> {
    let url = clouds.endpoints.aws(call.service, call.region);
    send_json_to(clouds, keys, &url, call, body, budget).await
}

/// [`send_json`] at a host of its own, signed for the call's service: SageMaker's API answers at
/// `api.sagemaker` (`sendAwsRequest`'s `host`).
pub(crate) async fn send_json_to(
    clouds: &Clouds,
    keys: &AwsKeys,
    url: &str,
    call: JsonCall<'_>,
    body: &Value,
    budget: &ReadBudget,
) -> Result<Value, ReadError> {
    let JsonCall {
        service,
        region,
        target,
        step,
        json_version,
        provider_title,
    } = call;
    let content_type = format!("application/x-amz-json-{json_version}");
    let url = url.to_string();
    let payload = body.to_string();
    let secrets: Vec<&str> = std::iter::once(keys.secret_access_key.as_str())
        .chain(keys.session_token.as_deref())
        .collect();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        budget.spend()?;
        let headers = ou_notifications::sign_aws_sigv4(
            "POST",
            &url,
            region,
            service,
            keys.access_key_id.trim(),
            &keys.secret_access_key,
            keys.session_token.as_deref(),
            payload.as_bytes(),
            Utc::now(),
        )
        .map_err(|e| CloudError::settings(format!("The AWS request could not be signed: {e}")))?;
        let sent = clouds
            .http
            .post(&url)
            .headers(headers)
            .header("x-amz-target", target)
            .header(reqwest::header::CONTENT_TYPE, content_type.as_str())
            .header(reqwest::header::ACCEPT, "application/json")
            .body(payload.clone())
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(provider_title, step, &error).into());
            }
        };
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str::<Value>(&text)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({})));
        }
        let code = error_code(&text);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || transient) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        return Err(classify(provider_title, step, status, &text, &secrets).into());
    }
}

/// A read of an AWS REST API (`sendAwsRestRequest`): a GET of `path` with `query`, signed when it
/// is sent, every try a request of the read's budget, sent again when AWS asks to slow down or
/// fails for now. Its JSON answer, `{}` when it has none.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn read_rest(
    clouds: &Clouds,
    keys: &AwsKeys,
    service: &str,
    region: &str,
    path: &str,
    query: &[(&str, String)],
    step: &str,
    provider_title: &str,
    budget: &ReadBudget,
) -> Result<Value, ReadError> {
    let base = clouds.endpoints.aws(service, region);
    let mut url = format!("{}{path}", base.trim_end_matches('/'));
    if !query.is_empty() {
        let encoded: Vec<String> = query
            .iter()
            .map(|(key, value)| {
                format!(
                    "{}={}",
                    utf8_percent_encode(key, crate::cloud_savings::cloud::URI_COMPONENT),
                    utf8_percent_encode(value, crate::cloud_savings::cloud::URI_COMPONENT)
                )
            })
            .collect();
        url = format!("{url}?{}", encoded.join("&"));
    }
    let secrets: Vec<&str> = std::iter::once(keys.secret_access_key.as_str())
        .chain(keys.session_token.as_deref())
        .collect();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        budget.spend()?;
        let headers = ou_notifications::sign_aws_sigv4(
            "GET",
            &url,
            region,
            service,
            keys.access_key_id.trim(),
            &keys.secret_access_key,
            keys.session_token.as_deref(),
            b"",
            Utc::now(),
        )
        .map_err(|e| CloudError::settings(format!("The AWS request could not be signed: {e}")))?;
        let sent = clouds
            .http
            .get(&url)
            .headers(headers)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(provider_title, step, &error).into());
            }
        };
        let status = response.status().as_u16();
        // A REST API names its error in a header as often as in its body.
        let error_type = response
            .headers()
            .get("x-amzn-errortype")
            .and_then(|value| value.to_str().ok())
            .map(|value| value.split(':').next().unwrap_or_default().to_string())
            .unwrap_or_default();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str::<Value>(&text)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({})));
        }
        let code = Some(error_code(&text))
            .filter(|code| !code.is_empty())
            .unwrap_or(error_type);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || transient) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let body = if text.trim_start().starts_with('{') || code.is_empty() {
            text
        } else {
            json!({ "__type": code, "message": text }).to_string()
        };
        let mut error = classify(provider_title, step, status, &body, &secrets);
        if status == 403 && error.kind == FailureKind::Other {
            error.kind = FailureKind::Permission;
        }
        return Err(error.into());
    }
}

/// A POST of an AWS REST JSON API (`sendAwsRestRequest` with `method: "POST"`, `isSafeToRepeat:
/// true`): signed for `service` and `region` against `base` + `path`, every try a request of the
/// read's budget, sent again when AWS asks to slow down or fails for now. Its JSON answer, `{}`
/// when it has none.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_rest_to(
    clouds: &Clouds,
    keys: &AwsKeys,
    base: &str,
    service: &str,
    region: &str,
    path: &str,
    body: &Value,
    step: &str,
    provider_title: &str,
    budget: &ReadBudget,
) -> Result<Value, ReadError> {
    let url = format!("{}{path}", base.trim_end_matches('/'));
    let payload = body.to_string();
    let secrets: Vec<&str> = std::iter::once(keys.secret_access_key.as_str())
        .chain(keys.session_token.as_deref())
        .collect();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        budget.spend()?;
        let headers = ou_notifications::sign_aws_sigv4(
            "POST",
            &url,
            region,
            service,
            keys.access_key_id.trim(),
            &keys.secret_access_key,
            keys.session_token.as_deref(),
            payload.as_bytes(),
            Utc::now(),
        )
        .map_err(|e| CloudError::settings(format!("The AWS request could not be signed: {e}")))?;
        let sent = clouds
            .http
            .post(&url)
            .headers(headers)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/json")
            .body(payload.clone())
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(provider_title, step, &error).into());
            }
        };
        let status = response.status().as_u16();
        let error_type = response
            .headers()
            .get("x-amzn-errortype")
            .and_then(|value| value.to_str().ok())
            .map(|value| value.split(':').next().unwrap_or_default().to_string())
            .unwrap_or_default();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str::<Value>(&text)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({})));
        }
        let code = Some(error_code(&text))
            .filter(|code| !code.is_empty())
            .unwrap_or(error_type);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || transient) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let body = if text.trim_start().starts_with('{') || code.is_empty() {
            text
        } else {
            json!({ "__type": code, "message": text }).to_string()
        };
        let mut error = classify(provider_title, step, status, &body, &secrets);
        if status == 403 && error.kind == FailureKind::Other {
            error.kind = FailureKind::Permission;
        }
        return Err(error.into());
    }
}

pub(crate) fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn array_of(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// Cost Explorer's Regions that are none: a global service, a fee.
fn read_cost_region(value: &str) -> String {
    let region = value.trim();
    if region == "global" || region == "NoRegion" {
        String::new()
    } else {
        region.to_string()
    }
}

/// One group of one day, keyed by what tells it apart, with each metric read.
#[derive(Debug, Clone, Default)]
struct CostGroup {
    account_id: String,
    day: String,
    service: String,
    region: String,
    currency: String,
    metrics: HashMap<String, f64>,
}

/// The groups of a read, in the order they were first met.
#[derive(Debug, Default)]
struct Groups {
    order: Vec<String>,
    groups: HashMap<String, CostGroup>,
}

/// What one window of costs is read with.
#[derive(Debug, Clone, Copy)]
pub struct CostAsk<'a> {
    /// Cost Explorer's Region.
    pub region: &'a str,
    /// The account the costs are of, when they are not grouped by account.
    pub account_id: &'a str,
    /// From an organization's management account: by account and service.
    pub group_by_account: bool,
    /// The account's own costs only: without this a management account's hold those of every
    /// account of its organization.
    pub own_costs_only: bool,
    /// The days.
    pub window: Window,
}

/// Cost Explorer's filter for the costs of `account_id` alone.
pub(super) fn costs_of(account_id: &str) -> Value {
    json!({"Dimensions": {"Key": "LINKED_ACCOUNT", "Values": [account_id]}})
}

/// `readAwsCostMetrics`: every group of a window for one request's metrics, followed to its
/// last page. `false` when it stopped at `AWS_COST_MAX_PAGES`.
async fn read_cost_metrics(
    clouds: &Clouds,
    keys: &AwsKeys,
    ask: &CostAsk<'_>,
    metrics: &[&str],
    filtered: bool,
    budget: &ReadBudget,
    groups: &mut Groups,
) -> Result<bool, ReadError> {
    let mut wanted = Vec::new();
    if filtered {
        wanted.push(
            json!({"Not": {"Dimensions": {"Key": "RECORD_TYPE", "Values": ["Credit", "Refund"]}}}),
        );
    }
    if ask.own_costs_only {
        wanted.push(costs_of(ask.account_id));
    }
    let mut token = String::new();
    for _ in 0..AWS_COST_MAX_PAGES {
        let mut body = json!({
            "TimePeriod": {"Start": to_day(ask.window.start), "End": to_day(ask.window.end)},
            "Granularity": "DAILY",
            "Metrics": metrics,
            "GroupBy": if ask.group_by_account {
                json!([
                    {"Type": "DIMENSION", "Key": "LINKED_ACCOUNT"},
                    {"Type": "DIMENSION", "Key": "SERVICE"},
                ])
            } else {
                json!([
                    {"Type": "DIMENSION", "Key": "SERVICE"},
                    {"Type": "DIMENSION", "Key": "REGION"},
                ])
            },
        });
        match wanted.as_slice() {
            [] => {}
            [only] => body["Filter"] = only.clone(),
            all => body["Filter"] = json!({ "And": all }),
        }
        if !token.is_empty() {
            body["NextPageToken"] = json!(token);
        }
        let call = JsonCall::v1_1("ce", ask.region, COST_TARGET, "cost request");
        let answer = send_json(clouds, keys, call, &body, budget).await?;
        for period in array_of(answer.get("ResultsByTime")) {
            let day = text_of(period.get("TimePeriod").and_then(|p| p.get("Start")));
            if day.is_empty() {
                continue;
            }
            for group in array_of(period.get("Groups")) {
                let keys: Vec<String> = array_of(group.get("Keys"))
                    .iter()
                    .map(|key| text_of(Some(key)))
                    .collect();
                let key_at = |index: usize| keys.get(index).cloned().unwrap_or_default();
                let account_id = if ask.group_by_account {
                    key_at(0)
                } else {
                    ask.account_id.to_string()
                };
                let service = if ask.group_by_account {
                    key_at(1)
                } else {
                    key_at(0)
                };
                let region = if ask.group_by_account {
                    String::new()
                } else {
                    read_cost_region(&key_at(1))
                };
                for metric in metrics {
                    let figure = group.get("Metrics").and_then(|m| m.get(*metric));
                    let amount = figure
                        .and_then(|f| f.get("Amount"))
                        .map_or(0.0, js::to_number);
                    let amount = if amount.is_finite() { amount } else { 0.0 };
                    if amount == 0.0 {
                        continue;
                    }
                    let currency = {
                        let unit = text_of(figure.and_then(|f| f.get("Unit")));
                        if unit.is_empty() {
                            CLOUD_COST_DEFAULT_CURRENCY.to_string()
                        } else {
                            unit
                        }
                    };
                    let key = json!([account_id, day, service, region, currency]).to_string();
                    if !groups.groups.contains_key(&key) {
                        groups.order.push(key.clone());
                    }
                    let entry = groups.groups.entry(key).or_insert_with(|| CostGroup {
                        account_id: account_id.clone(),
                        day: day.clone(),
                        service: service.clone(),
                        region: region.clone(),
                        currency,
                        metrics: HashMap::new(),
                    });
                    *entry.metrics.entry((*metric).to_string()).or_insert(0.0) += amount;
                }
            }
        }
        let next = text_of(answer.get("NextPageToken"));
        if next.is_empty() || next == token {
            return Ok(true);
        }
        token = next;
    }
    Ok(false)
}

/// `readAwsCostAndUsage`: one window's daily costs on each basis. A group one request answered
/// and the other did not is a cost on the bases that saw it and nothing on the others. The
/// second figure is `false` when a request stopped at its last page.
pub async fn read_cost_and_usage(
    clouds: &Clouds,
    keys: &AwsKeys,
    ask: &CostAsk<'_>,
    budget: &ReadBudget,
) -> Result<(Vec<CostRecord>, bool), ReadError> {
    let mut groups = Groups::default();
    let billed = read_cost_metrics(
        clouds,
        keys,
        ask,
        &[AWS_BILLED_METRIC, AWS_AMORTIZED_METRIC],
        true,
        budget,
        &mut groups,
    )
    .await?;
    if !billed {
        // Nothing of it is kept, and each request more costs money.
        return Ok((Vec::new(), false));
    }
    let net = read_cost_metrics(
        clouds,
        keys,
        ask,
        &[AWS_NET_METRIC],
        false,
        budget,
        &mut groups,
    )
    .await?;
    let records = groups
        .order
        .iter()
        .filter_map(|key| groups.groups.get(key))
        .map(|group| {
            let metric = |name: &str| group.metrics.get(name).copied().unwrap_or(0.0);
            CostRecord {
                account_id: group.account_id.clone(),
                day: group.day.clone(),
                service: group.service.clone(),
                region: group.region.clone(),
                resource_id: String::new(),
                currency: group.currency.clone(),
                amount: metric(AWS_BILLED_METRIC),
                amortized_amount: Some(metric(AWS_AMORTIZED_METRIC)),
                net_amount: Some(metric(AWS_NET_METRIC)),
                ..CostRecord::default()
            }
        })
        .collect();
    Ok((records, net))
}

/// `listAwsOrganizationAccounts`: the organization's active accounts, in the order AWS lists
/// them. An account's lifecycle is its `State`, else its older `Status`: only an ACTIVE one
/// has a role to sign in to.
pub async fn list_organization_accounts(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<Vec<(String, String)>, ReadError> {
    let mut accounts = Vec::new();
    let mut token = String::new();
    for _ in 0..ORGANIZATION_MAX_PAGES {
        let body = if token.is_empty() {
            json!({})
        } else {
            json!({"NextToken": token})
        };
        let call = JsonCall::v1_1(
            "organizations",
            region,
            ORGANIZATIONS_TARGET,
            "organization accounts request",
        );
        let answer = send_json(clouds, keys, call, &body, budget).await?;
        for account in array_of(answer.get("Accounts")) {
            let id = text_of(account.get("Id"));
            let state = {
                let state = text_of(account.get("State"));
                if state.is_empty() {
                    text_of(account.get("Status"))
                } else {
                    state
                }
            }
            .to_uppercase();
            if !id.is_empty() && (state.is_empty() || state == "ACTIVE") {
                accounts.push((id, text_of(account.get("Name"))));
            }
        }
        let next = text_of(answer.get("NextToken"));
        if next.is_empty() || next == token {
            break;
        }
        token = next;
    }
    Ok(accounts)
}

/// `describeAwsCostFailure`: why costs could not be read, in words the person can act on.
pub fn describe_cost_failure(error: &ReadError) -> (CostState, String) {
    let ReadError::Cloud(error) = error else {
        return (CostState::Failed, BUDGET_SPENT_MESSAGE.to_string());
    };
    let body = if error.body.is_empty() {
        error.message.as_str()
    } else {
        error.body.as_str()
    };
    let code = error_code(body);
    if code == "DataUnavailableException"
        || body
            .to_lowercase()
            .contains("not enabled for cost explorer")
    {
        return (
            CostState::NotSetUp,
            "Cost Explorer is not turned on for this account yet. Open Cost Explorer once in the AWS Billing and Cost Management console; its data arrives within a day.".to_string(),
        );
    }
    if error.kind == FailureKind::Permission {
        return (
            CostState::NotAllowed,
            "The role may not read Cost Explorer (ce:GetCostAndUsage). Run the setup command again to allow it.".to_string(),
        );
    }
    (CostState::Failed, error.message.chars().take(500).collect())
}

fn state_text(state: &Map<String, Value>, key: &str) -> Option<String> {
    state
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// The organization's accounts as the read state keeps them: id and name.
pub fn organization_accounts(state: &Map<String, Value>) -> Vec<(String, String)> {
    array_of(state.get("organizationAccounts"))
        .iter()
        .filter_map(|account| {
            let id = text_of(account.get("id"));
            (!id.is_empty()).then(|| (id, text_of(account.get("name"))))
        })
        .collect()
}

/// `getCostAccounts`: the accounts a read of costs is about - the one account, or every
/// account of the organization the last read listed, with the management account itself.
pub fn cost_accounts(settings: &ConnectionSettings, state: &Map<String, Value>) -> Vec<String> {
    let reached: Vec<String> = array_of(state.get("accounts"))
        .iter()
        .map(|account| text_of(Some(account)))
        .collect();
    if !is_organization(settings) {
        return vec![reached.first().cloned().unwrap_or_default()];
    }
    let mut accounts: Vec<String> = Vec::new();
    for account in reached
        .into_iter()
        .chain(organization_accounts(state).into_iter().map(|(id, _)| id))
    {
        if !account.is_empty() && !accounts.contains(&account) {
            accounts.push(account);
        }
    }
    accounts
}

/// Whether the organization's accounts are listed again: none are known, or they were listed
/// a day ago or more (`getOrganizationAccounts`).
pub(crate) fn organization_listing_due(state: &Map<String, Value>, now: DateTime<Utc>) -> bool {
    let listed_at = state_text(state, "organizationListedAt")
        .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
        .map(|at| at.with_timezone(&Utc));
    let fresh = listed_at.is_some_and(|at| now - at < ChronoDuration::days(1));
    organization_accounts(state).is_empty() || !fresh
}

/// `getOrganizationAccounts`: the organization's accounts, listed from its management account
/// once a day (or when none are known), and kept in the read state between.
pub(crate) async fn refresh_organization_accounts(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    keys: &AwsKeys,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<(), ReadError> {
    if !organization_listing_due(state, now) {
        return Ok(());
    }
    let listed =
        list_organization_accounts(clouds, keys, organizations_region(settings), budget).await?;
    let kept: Vec<Value> = listed
        .iter()
        .take(AWS_MAX_ORGANIZATION_ACCOUNTS)
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect();
    state.insert("organizationAccounts".to_string(), Value::Array(kept));
    state.insert("organizationAccountCount".to_string(), json!(listed.len()));
    state.insert(
        "organizationListedAt".to_string(),
        json!(super::summary::iso(now)),
    );
    Ok(())
}

/// The AWS connector's `readCosts`: what the connection's accounts cost per day, from Cost
/// Explorer. A refused credential is the error that fails the read; anything else is the
/// accounts' outcome, said in words they can act on, or - when not even the sign-in got that
/// far - an error the lane keeps as a warning and tries again within the hour.
///
/// `known` is what OneUptime holds of the account's resources: the costs per resource are kept
/// under their ids.
pub async fn read_costs(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    window: Window,
    known: &[TaggedResource],
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<CostsRead, CloudError> {
    let Some(region) = cost_region(settings) else {
        return Ok(CostsRead {
            accounts: AccountOutcome::all(
                &cost_accounts(settings, state),
                CostState::NotSetUp,
                Some("A GovCloud account's costs are read from the standard AWS account it is billed through. Connect that account to see them."),
            ),
            complete: true,
            ..CostsRead::default()
        });
    };
    let organization = is_organization(settings);
    let call = sign_in(clouds, settings, region, "").await?;
    let keys = call.keys();
    let mut warnings = Vec::new();
    if organization {
        match refresh_organization_accounts(clouds, settings, keys, state, now, budget).await {
            Ok(()) => {}
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                return Err(error)
            }
            Err(error) => warnings.push(format!(
                "The organization's accounts could not be listed: {error}"
            )),
        }
    }
    let mut accounts = cost_accounts(settings, state);
    if !organization && accounts.first().is_none_or(String::is_empty) {
        accounts = vec![
            caller_identity(clouds, keys, sts_region(settings))
                .await?
                .account,
        ];
    }
    // The costs per resource, when due, and the days they are read for: the account's own
    // figures cover every one of them, as they are split into the resources' costs and the rest.
    let resource_costs_on = is_resource_costs_on(settings);
    let resource_window = resource_costs_on
        .then(|| {
            let last_read_at = state_text(state, "resourceCostsReadAt");
            aws_resources::due_window(now, last_read_at.as_deref())
        })
        .flatten()
        // Not with the older days of a read made in parts.
        .filter(|due| due.end == window.end);
    let whole_window = Window {
        start: resource_window.map_or(window.start, |due| due.start.min(window.start)),
        end: window.end,
    };
    // Days added for the costs per resource can be what was too much: they are not added to the
    // next read, which asks for the same days again.
    let is_widened = whole_window != window;
    let given_up_at = is_widened.then(|| super::summary::iso(now));
    let account_id = accounts.first().map_or("", String::as_str);
    let ask = CostAsk {
        region,
        account_id,
        group_by_account: organization,
        own_costs_only: !organization && is_for_its_own_costs(state, account_id),
        window: whole_window,
    };
    let read = match read_cost_and_usage(clouds, keys, &ask, budget).await {
        Ok(read) => read,
        Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
            return Err(error)
        }
        Err(error) => {
            let (state, message) = describe_cost_failure(&error);
            warnings.push(message.clone());
            let is_spent = error == ReadError::BudgetSpent;
            return Ok(CostsRead {
                accounts: AccountOutcome::all(&accounts, state, Some(&message)),
                warnings,
                complete: false,
                is_too_large: is_spent && !is_widened,
                resource_costs_read_at: given_up_at.filter(|_| is_spent),
                ..CostsRead::default()
            });
        }
    };
    let (records, complete) = read;
    if !complete {
        warnings.push(
            "The accounts' costs had more pages than one read takes: they are read again shortly."
                .to_string(),
        );
        return Ok(CostsRead {
            accounts: AccountOutcome::all(
                &accounts,
                CostState::Failed,
                Some("The costs had more pages than one read takes: they are read again shortly."),
            ),
            warnings,
            complete: false,
            is_too_large: !is_widened,
            resource_costs_read_at: given_up_at,
            ..CostsRead::default()
        });
    }
    let mut seen = accounts.clone();
    for record in &records {
        if !seen.contains(&record.account_id) {
            seen.push(record.account_id.clone());
        }
    }
    let mut result = CostsRead {
        accounts: AccountOutcome::all(&seen, CostState::Reading, None),
        warnings,
        complete: true,
        window: is_widened.then_some(whole_window),
        records,
        ..CostsRead::default()
    };
    if resource_costs_on {
        let only_account = if organization {
            ""
        } else {
            seen.first().map_or("", String::as_str)
        };
        let reader = CostReader {
            clouds,
            keys,
            region,
            only_account: ask.own_costs_only.then_some(account_id),
            budget,
        };
        add_resource_costs(
            reader,
            &mut result,
            resource_window,
            &Places::new(known, only_account),
            &seen,
            now,
        )
        .await?;
    }
    Ok(result)
}

/// What Cost Explorer is asked with.
#[derive(Clone, Copy)]
struct CostReader<'a> {
    clouds: &'a Clouds,
    keys: &'a AwsKeys,
    region: &'a str,
    only_account: Option<&'a str>,
    budget: &'a ReadBudget,
}

/// `addResourceCosts`: the resources' costs, laid over the account's own figures - read when due
/// (`window`), each day read split into each resource's cost and the rest, and every other day
/// keeping what it was split into before. Whether they could be read goes on each account's
/// summary; a refused credential fails the read.
async fn add_resource_costs(
    reader: CostReader<'_>,
    result: &mut CostsRead,
    window: Option<Window>,
    places: &Places<'_>,
    accounts: &[String],
    now: DateTime<Utc>,
) -> Result<(), CloudError> {
    let read = match window {
        // Not due: every day keeps the resources it was split into.
        None => None,
        Some(window) => {
            let services = aws_resources::services_to_ask(&result.records, window);
            let ask = ResourceCostAsk {
                region: reader.region,
                services: &services,
                only_account: reader.only_account,
                window,
            };
            let read = aws_resources::read(reader.clouds, reader.keys, ask, reader.budget).await;
            Some((window, read))
        }
    };
    let mut costs = Vec::new();
    let mut covered = HashSet::new();
    let told = match read {
        None => None,
        Some((window, Ok(Some(read)))) => {
            costs = read;
            covered = aws_resources::days_of(window);
            result.resource_costs_read_at = Some(super::summary::iso(now));
            Some((CostState::Reading, None))
        }
        Some((_, Ok(None))) => {
            // Read again tomorrow, over the last days only: it fits then.
            result.resource_costs_read_at = Some(super::summary::iso(now));
            Some((
                CostState::Failed,
                Some("The costs per resource had more pages than one read takes: the next read takes the last three days only.".to_string()),
            ))
        }
        Some((_, Err(ReadError::Cloud(error)))) if error.kind == FailureKind::Authentication => {
            return Err(error)
        }
        Some((_, Err(error))) => {
            let (state, message) = aws_resources::describe_failure(&error);
            Some((state, Some(message)))
        }
    };
    result.records = aws_resources::split(
        std::mem::take(&mut result.records),
        &costs,
        &covered,
        places,
    );
    if let Some((state, message)) = told {
        result.warnings.extend(message.clone());
        result.resource_costs = Some(AccountOutcome::all(accounts, state, message.as_deref()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use chrono::NaiveDate;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn settings(config: Value) -> ConnectionSettings {
        ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "aws".to_string(),
            config: config.as_object().cloned().unwrap_or_default(),
            secrets: Map::new(),
        }
    }

    #[test]
    fn cost_explorer_answers_where_the_partition_says() {
        assert_eq!(cost_region(&settings(json!({}))), Some("us-east-1"));
        assert_eq!(
            cost_region(&settings(json!({"regions": "cn-north-1, cn-northwest-1"}))),
            Some("cn-northwest-1")
        );
        assert_eq!(
            cost_region(&settings(json!({"regions": "us-gov-west-1"}))),
            None
        );
        assert_eq!(
            organizations_region(&settings(json!({"regions": "us-gov-east-1"}))),
            "us-gov-west-1"
        );
        assert_eq!(
            sts_region(&settings(json!({"regions": "cn-north-1"}))),
            "cn-north-1"
        );
    }

    #[test]
    fn the_accounts_of_a_read_are_the_one_or_the_organizations() {
        let state = json!({
            "accounts": ["111111111111"],
            "organizationAccounts": [{"id": "222222222222", "name": "Dev"}, {"id": "111111111111"}],
        });
        let state = state.as_object().cloned().unwrap_or_default();
        assert_eq!(
            cost_accounts(&settings(json!({})), &state),
            vec!["111111111111".to_string()]
        );
        assert_eq!(
            cost_accounts(&settings(json!({"readScope": "organization"})), &state),
            vec!["111111111111".to_string(), "222222222222".to_string()]
        );
        // An access key never reads an organization.
        assert!(!is_organization(&settings(
            json!({"readScope": "organization", "authMethod": "aws-access-key"})
        )));
        assert_eq!(
            cost_accounts(&settings(json!({})), &Map::new()),
            vec![String::new()]
        );
        assert!(is_resource_costs_on(&settings(
            json!({"resourceCosts": "on"})
        )));
        assert!(!is_resource_costs_on(&settings(
            json!({"resourceCosts": "off"})
        )));
    }

    #[test]
    fn a_failure_is_said_in_words_the_person_can_act_on() {
        let unavailable = ReadError::Cloud(CloudError::from_status(
            "AWS cost request failed with HTTP 400: DataUnavailableException",
            400,
            r#"{"__type":"DataUnavailableException","Message":"Data is not available."}"#
                .to_string(),
        ));
        assert_eq!(describe_cost_failure(&unavailable).0, CostState::NotSetUp);
        let mut denied = CloudError::from_status("denied", 400, String::new());
        denied.kind = FailureKind::Permission;
        let (state, message) = describe_cost_failure(&ReadError::Cloud(denied));
        assert_eq!(state, CostState::NotAllowed);
        assert!(message.contains("ce:GetCostAndUsage"));
        assert_eq!(
            describe_cost_failure(&ReadError::BudgetSpent),
            (CostState::Failed, BUDGET_SPENT_MESSAGE.to_string())
        );
        let other = ReadError::Cloud(CloudError::settings("x".repeat(600)));
        assert_eq!(describe_cost_failure(&other).1.len(), 500);
        let classified = classify(
            "AWS",
            "cost request",
            400,
            r#"{"__type":"com.amazon#UnrecognizedClientException","message":"bad"}"#,
            &[],
        );
        assert_eq!(classified.kind, FailureKind::Authentication);
        assert!(classified
            .message
            .contains("UnrecognizedClientException: bad"));
        assert_eq!(read_cost_region("NoRegion"), "");
        assert_eq!(read_cost_region(" eu-west-1 "), "eu-west-1");
    }

    #[tokio::test]
    async fn aws_cost_http_helpers_and_read_costs_cover_rest_json_retries_and_grouping(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/{*rest}",
            any(|headers: HeaderMap, body: String| async move {
                let target = headers
                    .get("x-amz-target")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if target == COST_TARGET {
                    if body.contains("LINKED_ACCOUNT") {
                        return (
                            StatusCode::OK,
                            HeaderMap::new(),
                            json!({
                                "ResultsByTime": [{
                                    "TimePeriod": { "Start": "2026-11-01", "End": "2026-11-02" },
                                    "Groups": [{
                                        "Keys": ["123456789012", "Amazon EC2"],
                                        "Metrics": {
                                            "UnblendedCost": { "Amount": "12.50", "Unit": "USD" },
                                            "AmortizedCost": { "Amount": "10.00", "Unit": "USD" },
                                            "NetAmortizedCost": { "Amount": "9.00", "Unit": "USD" }
                                        }
                                    }]
                                }]
                            })
                            .to_string(),
                        );
                    }
                    return (
                        StatusCode::OK,
                        HeaderMap::new(),
                        json!({
                            "ResultsByTime": [{
                                "TimePeriod": { "Start": "2026-11-01", "End": "2026-11-02" },
                                "Groups": [{
                                    "Keys": ["Amazon S3", "NoRegion"],
                                    "Metrics": {
                                        "UnblendedCost": { "Amount": "3.25", "Unit": "USD" },
                                        "AmortizedCost": { "Amount": "3.25", "Unit": "USD" },
                                        "NetAmortizedCost": { "Amount": "3.00", "Unit": "USD" }
                                    }
                                }]
                            }]
                        })
                        .to_string(),
                    );
                }
                if body.contains("deny-me") {
                    let mut h = HeaderMap::new();
                    if let Ok(v) = "AccessDeniedException:extra".parse() {
                        h.insert("x-amzn-errortype", v);
                    }
                    return (StatusCode::FORBIDDEN, h, "forbidden".to_string());
                }
                (
                    StatusCode::OK,
                    HeaderMap::new(),
                    json!({"ok": true}).to_string(),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".to_string(),
            secret_access_key: "SECRETEXAMPLE".to_string(),
            session_token: Some("TOK".to_string()),
        };
        let clouds = Clouds::local(&base, keys.clone())?;
        let budget = ReadBudget::new(30, std::time::Duration::from_secs(10));

        // read_rest + post_rest_to success & 403 x-amzn-errortype classification
        let r = read_rest(
            &clouds,
            &keys,
            "eks",
            "us-east-1",
            "/v1/items",
            &[("limit", "10".to_string())],
            "get items",
            "AWS",
            &budget,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(r["ok"], true);

        let p = post_rest_to(
            &clouds,
            &keys,
            &base,
            "bcm-pricing-calculator",
            "us-east-1",
            "/v1/post",
            &json!({"k": "v"}),
            "post items",
            "AWS",
            &budget,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(p["ok"], true);

        let denied = post_rest_to(
            &clouds,
            &keys,
            &base,
            "bcm-pricing-calculator",
            "us-east-1",
            "/v1/post",
            &json!({"deny-me": true}),
            "post denied",
            "AWS",
            &budget,
        )
        .await;
        assert!(matches!(
            denied,
            Err(ReadError::Cloud(CloudError {
                kind: FailureKind::Permission,
                ..
            }))
        ));

        // read_cost_metrics for both group_by_account=true & false (filtered + unfiltered)
        let window = Window {
            start: NaiveDate::from_ymd_opt(2026, 11, 1).ok_or("date")?,
            end: NaiveDate::from_ymd_opt(2026, 11, 2).ok_or("date")?,
        };
        let mut g_org = Groups::default();
        assert!(read_cost_metrics(
            &clouds,
            &keys,
            &CostAsk {
                region: "us-east-1",
                account_id: "123456789012",
                group_by_account: true,
                own_costs_only: false,
                window,
            },
            &["UnblendedCost", "AmortizedCost", "NetAmortizedCost"],
            true,
            &budget,
            &mut g_org,
        )
        .await
        .map_err(|e| format!("{e:?}"))?);
        assert_eq!(g_org.groups.len(), 1);

        let mut g_acct = Groups::default();
        assert!(read_cost_metrics(
            &clouds,
            &keys,
            &CostAsk {
                region: "us-east-1",
                account_id: "123456789012",
                group_by_account: false,
                own_costs_only: false,
                window,
            },
            &["UnblendedCost"],
            false,
            &budget,
            &mut g_acct,
        )
        .await
        .map_err(|e| format!("{e:?}"))?);
        assert_eq!(g_acct.groups.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn aws_costs_coverage_push_govcloud_org_errors_and_resource_costs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. GovCloud returns NotSetUp without calling AWS
        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".into(),
            secret_access_key: "SECRETEXAMPLE".into(),
            session_token: None,
        };
        let dead = Clouds::local("http://127.0.0.1:1", keys.clone())?;
        let now = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")?.with_timezone(&Utc);
        let window = Window {
            start: NaiveDate::from_ymd_opt(2026, 11, 14).ok_or("date")?,
            end: NaiveDate::from_ymd_opt(2026, 11, 17).ok_or("date")?,
        };
        let budget = ReadBudget::new(40, std::time::Duration::from_secs(10));
        let gov_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".into(),
            config: Map::from_iter([
                ("authMethod".into(), json!("aws-access-key")),
                ("regions".into(), json!("us-gov-west-1")),
            ]),
            secrets: Map::from_iter([
                ("accessKeyId".into(), json!("AKIAEXAMPLE")),
                ("secretAccessKey".into(), json!("SECRETEXAMPLE")),
            ]),
        };
        let mut st = Map::new();
        let gov = read_costs(&dead, &gov_settings, &mut st, window, &[], now, &budget)
            .await
            .map_err(|e| e.message)?;
        assert!(gov.complete);

        // 2. Local mock for read_costs: STS fallback, CostExplorer 200 + resource costs, 403 error, 401 auth error, pagination overflow
        let mode = std::sync::Arc::new(parking_lot::Mutex::new("ok"));
        let mode_srv = std::sync::Arc::clone(&mode);
        let page_counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let page_counter_srv = std::sync::Arc::clone(&page_counter);
        let app = Router::new().fallback(any(
            move |headers: HeaderMap, body: axum::body::Bytes| {
                let mode_srv = std::sync::Arc::clone(&mode_srv);
                let page_counter_srv = std::sync::Arc::clone(&page_counter_srv);
                async move {
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let body_s = String::from_utf8_lossy(&body).into_owned();
                    let cur = *mode_srv.lock();
                    if body_s.contains("Action=GetCallerIdentity") {
                        return (
                            StatusCode::OK,
                            "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account><Arn>arn:aws:iam::123456789012:user/u</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>".to_string(),
                        );
                    }
                    if target.contains("GetCostAndUsageWithResources") {
                        return match cur {
                            "res_auth" => (
                                StatusCode::FORBIDDEN,
                                r#"{"__type":"UnrecognizedClientException","message":"bad key"}"#.to_string(),
                            ),
                            "res_err" => (
                                StatusCode::FORBIDDEN,
                                r#"{"__type":"AccessDeniedException","message":"no access"}"#.to_string(),
                            ),
                            _ => (
                                StatusCode::OK,
                                json!({
                                    "ResultsByTime": [{
                                        "TimePeriod": {"Start": "2026-11-15", "End": "2026-11-16"},
                                        "Groups": [{
                                            "Keys": ["i-123"],
                                            "Metrics": {
                                                "UnblendedCost": {"Amount": "2.00", "Unit": "USD"},
                                                "AmortizedCost": {"Amount": "2.00", "Unit": "USD"},
                                                "NetAmortizedCost": {"Amount": "1.80", "Unit": "USD"}
                                            }
                                        }]
                                    }]
                                })
                                .to_string(),
                            ),
                        };
                    }
                    if target.contains("GetCostAndUsage") {
                        return match cur {
                            "auth" => (
                                StatusCode::FORBIDDEN,
                                r#"{"__type":"InvalidClientTokenId","message":"bad key"}"#.to_string(),
                            ),
                            "denied" => (
                                StatusCode::FORBIDDEN,
                                r#"{"__type":"AccessDeniedException","message":"no ce"}"#.to_string(),
                            ),
                            "overflow" => {
                                let n = page_counter_srv
                                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                (
                                    StatusCode::OK,
                                    json!({"NextPageToken": format!("more-{n}"), "ResultsByTime": []})
                                        .to_string(),
                                )
                            }
                            _ => (
                                StatusCode::OK,
                                json!({
                                    "ResultsByTime": [{
                                        "TimePeriod": {"Start": "2026-11-15", "End": "2026-11-16"},
                                        "Groups": [{
                                            "Keys": ["Amazon Elastic Compute Cloud - Compute"],
                                            "Metrics": {
                                                "UnblendedCost": {"Amount": "5.00", "Unit": "USD"},
                                                "AmortizedCost": {"Amount": "4.50", "Unit": "USD"},
                                                "NetAmortizedCost": {"Amount": "4.00", "Unit": "USD"}
                                            }
                                        }]
                                    }]
                                })
                                .to_string(),
                            ),
                        };
                    }
                    (StatusCode::OK, "{}".to_string())
                }
            },
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let clouds = Clouds::local(&format!("http://{addr}"), keys)?;

        let mut base_settings = gov_settings;
        base_settings
            .config
            .insert("regions".into(), json!("us-east-1"));
        base_settings
            .config
            .insert(RESOURCE_COSTS_FIELD_KEY.into(), json!("on"));

        // Success with STS caller_identity fallback + resource costs split
        let mut st_ok = Map::new();
        let ok = read_costs(
            &clouds,
            &base_settings,
            &mut st_ok,
            window,
            &[],
            now,
            &budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert!(ok.complete);
        assert!(ok.resource_costs_read_at.is_some());

        // Resource costs AccessDenied (recorded on summary, succeeds overall)
        *mode.lock() = "res_err";
        let mut st_re = Map::new();
        let re = read_costs(
            &clouds,
            &base_settings,
            &mut st_re,
            window,
            &[],
            now,
            &budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert!(re.complete);

        // Resource costs auth failure bubbles Err
        *mode.lock() = "res_auth";
        assert!(read_costs(
            &clouds,
            &base_settings,
            &mut Map::new(),
            window,
            &[],
            now,
            &budget
        )
        .await
        .is_err());

        // CostExplorer AccessDenied -> incomplete with warning
        *mode.lock() = "denied";
        let den = read_costs(
            &clouds,
            &base_settings,
            &mut Map::new(),
            window,
            &[],
            now,
            &budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert!(!den.complete);
        assert!(!den.warnings.is_empty());

        // CostExplorer Auth -> Err
        *mode.lock() = "auth";
        assert!(read_costs(
            &clouds,
            &base_settings,
            &mut Map::new(),
            window,
            &[],
            now,
            &budget
        )
        .await
        .is_err());

        // CostExplorer page overflow -> incomplete. With days added for the costs per resource,
        // the next read asks for the same days without those; then the days are too many.
        *mode.lock() = "overflow";
        let big_budget = ReadBudget::new(500, std::time::Duration::from_secs(20));
        let mut st_ov = Map::new();
        for is_too_large in [false, true] {
            let ov = read_costs(
                &clouds,
                &base_settings,
                &mut st_ov,
                window,
                &[],
                now,
                &big_budget,
            )
            .await
            .map_err(|e| e.message)?;
            assert!(!ov.complete);
            assert_eq!(ov.is_too_large, is_too_large);
            assert_eq!(ov.resource_costs_read_at.is_some(), !is_too_large);
            if let Some(at) = ov.resource_costs_read_at {
                st_ov.insert("resourceCostsReadAt".to_string(), json!(at));
            }
        }

        // GovCloud read_costs returns NotSetUp immediately
        let mut gov_settings = base_settings.clone();
        gov_settings.config.insert(
            "roleArn".into(),
            json!("arn:aws-us-gov:iam::111111111111:role/Read"),
        );
        gov_settings
            .config
            .insert("regions".into(), json!("us-gov-west-1"));
        let gov = read_costs(
            &clouds,
            &gov_settings,
            &mut Map::new(),
            window,
            &[],
            now,
            &budget,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(gov.accounts[0].state, CostState::NotSetUp);

        srv.abort();
        Ok(())
    }
}
