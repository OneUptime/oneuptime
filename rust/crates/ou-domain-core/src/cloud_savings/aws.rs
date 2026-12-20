//! AWS (Node's `Cloud/AwsSavingsActions.ts`): an EC2 instance or an RDS database stopped
//! and started again, or resized and sized back; an EBS volume moved from gp2 to gp3 (as
//! fast as it was), or deleted after a final snapshot it is made again from; a snapshot
//! deleted; an Elastic IP released. Signed in as the connection says: with its access key,
//! or through its role with the project's own external id (`AwsSts.ts`), which is used
//! only once the role is seen to require it.

use super::cloud::{
    final_snapshot_name, js_number, js_string, kept_text, scrub, split_list, truthy, CloudError,
    ConnectionSettings, FailureKind, StepOutcome, ACTION_TAG_KEY, NO_BREAK_SPACE,
};
use super::clouds::{needs, not_made, Clouds, Run, CANNOT_BE_UNDONE};
use super::plan::{
    CHANGE_VOLUME_TYPE, DELETE_SNAPSHOT, DELETE_VOLUME, RELEASE_ADDRESS, RESIZE_DATABASE,
    RESIZE_INSTANCE, STOP_DATABASE, STOP_INSTANCE,
};
use super::target::{TYPE_ADDRESS, TYPE_DATABASE, TYPE_INSTANCE, TYPE_SNAPSHOT, TYPE_VOLUME};
use super::xml::{read_children, read_tag, read_tags};
use crate::cloud_reads::oneuptime_aws_sessions::{
    remember as remember_aws_session, AwsRolePurpose, RememberAwsSession,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Instant;

const PROVIDER_TITLE: &str = "AWS";
/// gp2 gives 3 IOPS a GiB, 100 at least and 16,000 at most; gp3 gives 3,000 at least.
const GP3_BASE_IOPS: i64 = 3000;
const GP2_MAX_IOPS: i64 = 16000;
/// gp2 gives 250 MiB/s above 170 GiB, 128 below; gp3 gives 125 at least.
const GP2_HIGH_THROUGHPUT_FROM_GIB: i64 = 170;
const EC2_VERSION: &str = "2016-11-15";
const RDS_VERSION: &str = "2014-10-31";
const STS_VERSION: &str = "2011-06-15";

/// A session lasts an hour; it is used until five minutes before that.
const ROLE_SESSION_SECONDS: i64 = 3600;
const SESSION_REUSE_MARGIN_SECONDS: i64 = 5 * 60;

/// The role check: a quarter of an hour, with a session policy that denies everything.
const ROLE_CHECK_SESSION_SECONDS: i64 = 900;
const ROLE_CHECK_SESSION_POLICY: &str =
    r#"{"Version":"2012-10-17","Statement":[{"Effect":"Deny","Action":"*","Resource":"*"}]}"#;
/// How long a check holds: a pass a day, a refusal an hour.
const ROLE_CHECK_PASS_SECONDS: u64 = 24 * 60 * 60;
const ROLE_CHECK_REFUSAL_SECONDS: u64 = 60 * 60;

/// What AWS answers a sign-in the role's trust policy does not allow.
const TRUST_REFUSAL_CODE: &str = "AccessDenied";

/// The error codes that mean the credential or its signature was refused.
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

const THROTTLING_CODES: [&str; 14] = [
    "Throttling",
    "ThrottlingException",
    "ThrottledException",
    "RequestThrottledException",
    "TooManyRequestsException",
    "ProvisionedThroughputExceededException",
    "TransactionInProgressException",
    "LimitExceededException",
    "PriorRequestNotComplete",
    "RequestThrottled",
    "EC2ThrottledException",
    "RequestLimitExceeded",
    "SlowDown",
    "BandwidthLimitExceeded",
];

const TRANSIENT_CODES: [&str; 9] = [
    "RequestTimeout",
    "RequestTimeoutException",
    "InternalError",
    "IDPCommunicationError",
    "InternalFailure",
    "ServiceUnavailable",
    "InternalServerException",
    "InternalServiceException",
    "FederationSourceRetryableException",
];

/// What a project is told when the check of its role, or the sign-in to it, fails
/// (`CLOUD_CONNECT_ROLE_SIGN_IN_WORDS`).
mod words {
    pub const CHECK_RATE_LIMITED: &str = "AWS asked OneUptime to slow down while it checked that the role requires your project's external ID, so nothing was read through it. OneUptime tries again on the next read.";
    pub const SIGN_IN_RATE_LIMITED: &str = "AWS asked OneUptime to slow down while it signed in to the role, so nothing was read through it. OneUptime tries again on the next read.";
    pub const CHECK_UNANSWERED: &str = "AWS did not answer while OneUptime checked that the role requires your project's external ID, so nothing was read through it. OneUptime tries again on the next read.";
    pub const SIGN_IN_UNANSWERED: &str = "AWS did not answer while OneUptime signed in to the role, so nothing was read through it. OneUptime tries again on the next read.";
    pub const SERVER_CREDENTIALS_REFUSED: &str = "AWS did not take the credentials this OneUptime signs in to roles with, so it could not sign in to the role. That is not the role's setup: OneUptime tries again on the next read, and the server's log says why.";
    pub const CHECK_FAILED: &str = "OneUptime could not check that the role requires your project's external ID, so it does not sign in to it. Check that the role ARN is right, then test the connection again.";
    pub const SIGN_IN_NOT_PERMITTED: &str = "OneUptime could not sign in to the role. Check that the role exists and trusts OneUptime with your project's external ID: run the setup command again.";
    pub const SIGN_IN_REFUSED: &str = "AWS did not let OneUptime sign in to the role. Check that the role ARN is right and that the role trusts OneUptime with your project's external ID: run the setup command again.";
    pub const NO_CREDENTIALS_RETURNED: &str = "AWS did not return credentials for the role.";
    pub const NO_SERVER_IDENTITY: &str = "This OneUptime has no AWS identity to sign in to the role with: no Cloud Connect access key is set, and the server's own AWS credentials did not work. The server's log says why. Connect with an access key instead.";
}

/// AWS keys: an access key, or a role's session.
#[derive(Clone, PartialEq, Eq)]
pub struct AwsKeys {
    /// The access key id.
    pub access_key_id: String,
    /// Its secret.
    pub secret_access_key: String,
    /// A session's token.
    pub session_token: Option<String>,
}

impl std::fmt::Debug for AwsKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsKeys")
            .field("access_key_id", &self.access_key_id)
            .finish_non_exhaustive()
    }
}

/// What the role check found: the role requires the project's external id, or takes any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleVerdict {
    /// Signed in to only with the project's own external id.
    RequiresExternalId,
    /// Signed in to with any id: not used.
    TakesAnyExternalId,
}

/// The external id an AWS role trusts OneUptime with, for one project (Node's
/// `getAwsExternalIdForProject`): "oneuptime-" and the first 32 hexadecimal digits of the
/// SHA-256 of `cloud-connection-aws-external-id:<project id>`.
pub fn external_id_for_project(project_id: &str) -> String {
    let digest = hex::encode(Sha256::digest(
        format!(
            "cloud-connection-aws-external-id:{}",
            project_id.trim().to_lowercase()
        )
        .as_bytes(),
    ));
    format!("oneuptime-{}", digest.get(..32).unwrap_or(&digest))
}

/// What a project is told of a role that lets OneUptime in with any external id.
pub fn role_without_external_id_message(project_id: &str) -> String {
    let condition = format!(
        "\"Condition\":{{\"StringEquals\":{{\"sts:ExternalId\":\"{}\"}}}}",
        external_id_for_project(project_id)
    );
    format!(
        "This role lets OneUptime sign in without your project's external ID, so any project that knows its ARN could read your AWS account through OneUptime. OneUptime does not use it until its trust policy requires the external ID: add {condition} to the statement that trusts OneUptime, or run the setup command again and connect the role it prints."
    )
}

/// Node's `getRoleSessionName`: "OneUptime-" and the connection's id, letters and digits.
pub fn role_session_name(connection_id: &str) -> String {
    let id: String = connection_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let id = if id.is_empty() {
        "test".to_string()
    } else {
        id
    };
    format!("OneUptime-{id}").chars().take(64).collect()
}

/// Node's `isAwsRoleArn`.
pub fn is_role_arn(value: &str) -> bool {
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() != 6 || parts[0] != "arn" || parts[2] != "iam" {
        return false;
    }
    if !matches!(parts[1], "aws" | "aws-us-gov" | "aws-cn") {
        return false;
    }
    let account = parts[4];
    if !parts[3].is_empty() || account.len() != 12 || !account.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let resource = parts[5];
    let Some(name) = resource.strip_prefix("role/") else {
        return false;
    };
    !name.is_empty()
        && resource.len() <= 517
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+=,.@_-/".contains(c))
        && !resource.ends_with('/')
}

/// The STS Region for a connection: its first Region's partition's home.
pub fn sts_region(settings: &ConnectionSettings) -> &'static str {
    let first = split_list(&settings.config_text("regions"))
        .into_iter()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if first.starts_with("cn-") {
        "cn-north-1"
    } else if first.starts_with("us-gov-") {
        "us-gov-west-1"
    } else {
        "us-east-1"
    }
}

/// The code an AWS error answer names: its XML `<Code>`, or its JSON `__type`.
pub fn error_code(body: &str) -> String {
    let text = body.trim();
    if text.starts_with('{') {
        let Ok(parsed) = serde_json::from_str::<Value>(text) else {
            return String::new();
        };
        let kind = parsed
            .get("__type")
            .or_else(|| parsed.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("");
        return match kind.rfind('#') {
            Some(at) => kind.get(at + 1..).unwrap_or("").to_string(),
            None => kind.to_string(),
        };
    }
    read_tag(text, "Code")
}

/// The message an AWS error answer gives.
pub fn error_message(body: &str) -> String {
    let text = body.trim();
    if text.starts_with('{') {
        return serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|parsed| {
                parsed
                    .get("message")
                    .or_else(|| parsed.get("Message"))
                    .and_then(Value::as_str)
                    .map(|m| m.trim().to_string())
            })
            .unwrap_or_default();
    }
    read_tag(text, "Message")
}

/// Why AWS refused a call, read from its access-denied message (Node's `AwsRefusalCause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwsRefusalCause {
    /// No identity-based policy on the caller allows the action.
    NoIdentityPolicyAllows,
    /// The resource's own policy explicitly denies or fails to allow the caller.
    ResourcePolicy,
    /// Any other refusal (SCP, permissions boundary, bare "Access Denied").
    Unknown,
}

/// Classifies why AWS refused a call from its error body (Node's `awsRefusalCauseOf`).
pub fn aws_refusal_cause_of(body: &str) -> AwsRefusalCause {
    let words = error_message(body)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if words.contains("because no identity-based policy allows") {
        return AwsRefusalCause::NoIdentityPolicyAllows;
    }
    if words.contains("with an explicit deny in a resource-based policy")
        || words.contains("because no resource-based policy allows")
    {
        return AwsRefusalCause::ResourcePolicy;
    }
    AwsRefusalCause::Unknown
}

/// RFC 3986's unreserved characters are kept; everything else is percent-encoded.
const FORM: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn form_encode(fields: &[(&str, String)]) -> String {
    fields
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                utf8_percent_encode(key, FORM),
                utf8_percent_encode(value, FORM)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// One AWS query API call's failure, with the code AWS named.
fn classify(step: &str, status: u16, body: &str, secrets: &[&str]) -> CloudError {
    classify_with_provider(PROVIDER_TITLE, step, status, body, secrets)
}

fn classify_with_provider(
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

/// One signed AWS JSON 1.1 call (such as WAFv2 `AWSWAF_20190729.*`), using the connection's
/// access key or IAM role (with project external ID check). Returns the parsed JSON body and the
/// credential subject (`"The role"` or `"The access key"`).
#[allow(clippy::too_many_arguments)]
pub async fn send_json_1_1(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    account_id: &str,
    service: &str,
    region: &str,
    target: &str,
    body: &Value,
    step: &str,
    provider_title: &str,
    safe_to_repeat: bool,
) -> Result<(Value, &'static str), CloudError> {
    let call = sign_in(clouds, settings, region, account_id).await?;
    let url = clouds.endpoints.aws(service, region);
    let payload = body.to_string();
    let secrets: Vec<&str> = std::iter::once(call.keys.secret_access_key.as_str())
        .chain(call.keys.session_token.as_deref())
        .collect();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let headers = ou_notifications::sign_aws_sigv4(
            "POST",
            &url,
            region,
            service,
            call.keys.access_key_id.trim(),
            &call.keys.secret_access_key,
            call.keys.session_token.as_deref(),
            payload.as_bytes(),
            Utc::now(),
        )
        .map_err(|e| CloudError::settings(format!("The AWS request could not be signed: {e}")))?;
        let sent = clouds
            .http
            .post(&url)
            .headers(headers)
            .header(reqwest::header::CONTENT_TYPE, "application/x-amz-json-1.1")
            .header("X-Amz-Target", target)
            .header(reqwest::header::ACCEPT, "application/json")
            .body(payload.clone())
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(provider_title, step, &error));
            }
        };
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            let parsed = if text.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}))
            };
            return Ok((parsed, call.subject));
        }
        let code = error_code(&text);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || (transient && safe_to_repeat)) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        return Err(classify_with_provider(
            provider_title,
            step,
            status,
            &text,
            &secrets,
        ));
    }
}

/// A call to one AWS query API, signed with `keys`.
struct Query<'a> {
    keys: &'a AwsKeys,
    service: &'a str,
    region: &'a str,
    step: &'a str,
    /// Whether sending it again after a failure for now cannot do its work twice.
    safe_to_repeat: bool,
    /// Where it is sent, when not the service's own host in the Region: IAM's global one.
    url: Option<&'a str>,
}

async fn send(
    clouds: &Clouds,
    query: &Query<'_>,
    fields: &[(&str, String)],
) -> Result<String, CloudError> {
    let url = query.url.map_or_else(
        || clouds.endpoints.aws(query.service, query.region),
        str::to_string,
    );
    let body = form_encode(fields);
    let secrets: Vec<&str> = std::iter::once(query.keys.secret_access_key.as_str())
        .chain(query.keys.session_token.as_deref())
        .collect();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let headers = ou_notifications::sign_aws_sigv4(
            "POST",
            &url,
            query.region,
            query.service,
            query.keys.access_key_id.trim(),
            &query.keys.secret_access_key,
            query.keys.session_token.as_deref(),
            body.as_bytes(),
            Utc::now(),
        )
        .map_err(|e| CloudError::settings(format!("The AWS request could not be signed: {e}")))?;
        let sent = clouds
            .http
            .post(&url)
            .headers(headers)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded; charset=utf-8",
            )
            .header(reqwest::header::ACCEPT, "application/xml")
            .body(body.clone())
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                if query.safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, query.step, &error));
            }
        };
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return Ok(text);
        }
        let code = error_code(&text);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || (transient && query.safe_to_repeat)) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        return Err(classify(query.step, status, &text, &secrets));
    }
}

/// One read-only call of an AWS query API at `url`, from a read's budget (Node's
/// `sendAwsRequest` with a form body): its XML answer. A try AWS asks to slow down for, or
/// that fails for now, is sent again.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn read_query(
    clouds: &Clouds,
    keys: &AwsKeys,
    url: &str,
    service: &str,
    region: &str,
    step: &str,
    fields: &[(&str, String)],
    budget: &crate::cloud_costs::records::ReadBudget,
) -> Result<String, crate::cloud_costs::records::ReadError> {
    budget.spend()?;
    let query = Query {
        keys,
        service,
        region,
        step,
        safe_to_repeat: true,
        url: Some(url),
    };
    Ok(send(clouds, &query, fields).await?)
}

/// Encodes each `/`-separated path segment with AWS's RFC-3986 unreserved set (`encodeAwsPath`).
pub fn encode_aws_path(path: &str) -> String {
    if path.is_empty() || path == "/" {
        return "/".to_string();
    }
    let normalized = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    normalized
        .split('/')
        .map(|segment| utf8_percent_encode(segment, FORM).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// Encodes sorted AWS query parameters (`encodeAwsQuery`), preserving empty values like `logging=`.
pub fn encode_aws_query(query: &[(&str, &str)]) -> String {
    let mut pairs: Vec<(String, String)> = query
        .iter()
        .map(|(k, v)| {
            (
                utf8_percent_encode(k, FORM).to_string(),
                utf8_percent_encode(v, FORM).to_string(),
            )
        })
        .collect();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// The answer of one AWS REST call ([`send_aws_rest`]).
#[derive(Debug, Clone)]
pub struct AwsRestAnswer {
    /// HTTP status code.
    pub status: u16,
    /// Response headers.
    pub headers: reqwest::header::HeaderMap,
    /// Response body bytes (capped to `max_body_bytes` when specified).
    pub bytes: Vec<u8>,
}

impl AwsRestAnswer {
    /// Response body interpreted as UTF-8 text (lossy).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

/// Sends a signed AWS Query API call (`POST /` with form-encoded body, XML response).
#[allow(clippy::too_many_arguments)]
pub async fn send_aws_query(
    clouds: &Clouds,
    keys: &AwsKeys,
    service: &str,
    region: &str,
    url_override: Option<&str>,
    fields: &[(&str, String)],
    step: &str,
    safe_to_repeat: bool,
) -> Result<String, CloudError> {
    send(
        clouds,
        &Query {
            keys,
            service,
            region,
            step,
            safe_to_repeat,
            url: url_override,
        },
        fields,
    )
    .await
}

/// Sends a signed AWS JSON-protocol API call (`POST /` with `X-Amz-Target`).
#[allow(clippy::too_many_arguments)]
pub async fn send_aws_json(
    clouds: &Clouds,
    keys: &AwsKeys,
    service: &str,
    region: &str,
    url_override: Option<&str>,
    target: &str,
    json_version: &str,
    body: &Value,
    step: &str,
    safe_to_repeat: bool,
) -> Result<Value, CloudError> {
    let url = url_override.map_or_else(|| clouds.endpoints.aws(service, region), str::to_string);
    let content_type = format!("application/x-amz-json-{json_version}");
    let payload = body.to_string();
    let secrets: Vec<&str> = std::iter::once(keys.secret_access_key.as_str())
        .chain(keys.session_token.as_deref())
        .collect();
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let headers = ou_notifications::sign_aws_sigv4_with_headers(
            "POST",
            &url,
            region,
            service,
            keys.access_key_id.trim(),
            &keys.secret_access_key,
            keys.session_token.as_deref(),
            &[
                ("content-type", content_type.as_str()),
                ("x-amz-target", target),
            ],
            payload.as_bytes(),
            Utc::now(),
        )
        .map_err(|e| CloudError::settings(format!("The AWS request could not be signed: {e}")))?;
        let sent = clouds
            .http
            .post(&url)
            .headers(headers)
            .header(reqwest::header::ACCEPT, "application/json")
            .body(payload.clone())
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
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
        if (throttled || (transient && safe_to_repeat)) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        return Err(classify(step, status, &text, &secrets));
    }
}

/// Sends a signed AWS REST API request (S3, S3 Control, OpenSearch, EFS, etc.).
///
/// Signs all `extra_headers` (including `x-amz-expected-bucket-owner`, `x-amz-account-id`,
/// `content-type`, `range`) with SigV4. When `max_body_bytes` is `Some(limit)`, streams the
/// response and stops once `limit` bytes have been read.
#[allow(clippy::too_many_arguments)]
pub async fn send_aws_rest(
    clouds: &Clouds,
    keys: &AwsKeys,
    service: &str,
    region: &str,
    url_override: Option<&str>,
    method: reqwest::Method,
    path: &str,
    query: &[(&str, &str)],
    extra_headers: &[(&str, &str)],
    body: &[u8],
    step: &str,
    max_body_bytes: Option<usize>,
    safe_to_repeat: bool,
) -> Result<AwsRestAnswer, CloudError> {
    let region = if region.trim().is_empty() {
        "us-east-1"
    } else {
        region.trim()
    };
    let base = url_override.map_or_else(|| clouds.endpoints.aws(service, region), str::to_string);
    let encoded_path = encode_aws_path(path);
    let encoded_query = encode_aws_query(query);
    let url = if encoded_query.is_empty() {
        format!("{}{encoded_path}", base.trim_end_matches('/'))
    } else {
        format!(
            "{}{encoded_path}?{encoded_query}",
            base.trim_end_matches('/')
        )
    };
    let secrets: Vec<&str> = std::iter::once(keys.secret_access_key.as_str())
        .chain(keys.session_token.as_deref())
        .collect();
    let mut attempt = 0u32;
    'retry: loop {
        attempt += 1;
        let headers = ou_notifications::sign_aws_sigv4_with_headers(
            method.as_str(),
            &url,
            region,
            service,
            keys.access_key_id.trim(),
            &keys.secret_access_key,
            keys.session_token.as_deref(),
            extra_headers,
            body,
            Utc::now(),
        )
        .map_err(|e| CloudError::settings(format!("The AWS request could not be signed: {e}")))?;
        let mut req = clouds.http.request(method.clone(), &url).headers(headers);
        if !body.is_empty() || matches!(method, reqwest::Method::PUT | reqwest::Method::POST) {
            req = req.body(body.to_vec());
        }
        let sent = req.send().await;
        let mut response = match sent {
            Ok(response) => response,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue 'retry;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let status = response.status().as_u16();
        let resp_headers = response.headers().clone();
        if (200..300).contains(&status) {
            let bytes = match max_body_bytes {
                Some(limit) => {
                    let mut out: Vec<u8> = Vec::new();
                    while out.len() < limit {
                        match response.chunk().await {
                            Ok(Some(chunk)) => {
                                let remaining = limit.saturating_sub(out.len());
                                let take = chunk.len().min(remaining);
                                out.extend_from_slice(&chunk[..take]);
                                if take < chunk.len() {
                                    break;
                                }
                            }
                            Ok(None) => break,
                            Err(error) => {
                                if safe_to_repeat && attempt < clouds.attempts {
                                    clouds.pause(attempt).await;
                                    continue 'retry;
                                }
                                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
                            }
                        }
                    }
                    out
                }
                None => response
                    .bytes()
                    .await
                    .map(|b| b.to_vec())
                    .unwrap_or_default(),
            };
            return Ok(AwsRestAnswer {
                status,
                headers: resp_headers,
                bytes,
            });
        }
        let error_type = resp_headers
            .get("x-amzn-errortype")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(':').next().unwrap_or_default().trim().to_string())
            .unwrap_or_default();
        let text = response.text().await.unwrap_or_default();
        let code = Some(error_code(&text))
            .filter(|c| !c.is_empty())
            .unwrap_or(error_type);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || (transient && safe_to_repeat)) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue 'retry;
        }
        let error_body = if text.trim_start().starts_with('{')
            || text.trim_start().starts_with('<')
            || code.is_empty()
        {
            text
        } else {
            json!({ "__type": code, "message": text }).to_string()
        };
        return Err(classify(step, status, &error_body, &secrets));
    }
}

/// Reads an S3 REST endpoint (`GET`), signed with SigV4 through `settings` (Node's
/// `sendAwsRestRequest` for `service: "s3"`): returns at most `max_body_bytes` of the response
/// body, streaming so oversized objects never exhaust memory. Retries on AWS throttling and
/// transient 5xx failures.
#[allow(clippy::too_many_arguments)]
pub async fn read_s3_rest(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    region: &str,
    account: &str,
    path: &str,
    query: &[(&str, &str)],
    max_body_bytes: usize,
    step: &str,
) -> Result<Vec<u8>, CloudError> {
    let region = if region.trim().is_empty() {
        "us-east-1"
    } else {
        region.trim()
    };
    let base = clouds.endpoints.aws("s3", region);
    let encoded_path = encode_aws_path(path);
    let encoded_query = encode_aws_query(query);
    let url = if encoded_query.is_empty() {
        format!("{}{encoded_path}", base.trim_end_matches('/'))
    } else {
        format!(
            "{}{encoded_path}?{encoded_query}",
            base.trim_end_matches('/')
        )
    };
    let mut attempt = 0u32;
    'retry: loop {
        attempt += 1;
        let call = sign_in(clouds, settings, region, account).await?;
        let keys = &call.keys;
        let secrets: Vec<&str> = std::iter::once(keys.secret_access_key.as_str())
            .chain(keys.session_token.as_deref())
            .collect();
        let headers = ou_notifications::sign_aws_sigv4(
            "GET",
            &url,
            region,
            "s3",
            keys.access_key_id.trim(),
            &keys.secret_access_key,
            keys.session_token.as_deref(),
            b"",
            Utc::now(),
        )
        .map_err(|e| CloudError::settings(format!("The AWS request could not be signed: {e}")))?;
        let sent = clouds.http.get(&url).headers(headers).send().await;
        let mut response = match sent {
            Ok(response) => response,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue 'retry;
                }
                return Err(CloudError::unreachable("AWS S3", step, &error));
            }
        };
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            let mut bytes: Vec<u8> = Vec::new();
            while bytes.len() < max_body_bytes {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        let remaining = max_body_bytes.saturating_sub(bytes.len());
                        let take = chunk.len().min(remaining);
                        bytes.extend_from_slice(&chunk[..take]);
                        if take < chunk.len() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        if attempt < clouds.attempts {
                            clouds.pause(attempt).await;
                            continue 'retry;
                        }
                        return Err(CloudError::unreachable("AWS S3", step, &error));
                    }
                }
            }
            return Ok(bytes);
        }
        let text = response.text().await.unwrap_or_default();
        let code = error_code(&text);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || transient) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue 'retry;
        }
        return Err(classify(step, status, &text, &secrets));
    }
}

/// Who a key is on AWS (Node's `AwsCallerIdentity`): its account, and its ARN.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsCallerIdentity {
    /// The account the key belongs to.
    pub account: String,
    /// The key's ARN: a user's, or a role session's.
    pub arn: String,
}

impl AwsCallerIdentity {
    /// The principal a customer's role trusts: this identity's whole account, in its
    /// partition (Node's `getTrustedPrincipalArn`).
    pub fn trusted_principal_arn(&self) -> String {
        let partition = if self.arn.starts_with("arn:aws-us-gov:") {
            "aws-us-gov"
        } else if self.arn.starts_with("arn:aws-cn:") {
            "aws-cn"
        } else {
            "aws"
        };
        format!("arn:{partition}:iam::{}:root", self.account)
    }
}

/// Who `keys` are on AWS, asked of STS in `region` (sts:GetCallerIdentity, Node's
/// `getCallerIdentity`).
pub async fn caller_identity(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
) -> Result<AwsCallerIdentity, CloudError> {
    let text = send(
        clouds,
        &Query {
            keys,
            service: "sts",
            region,
            step: "sign-in check",
            url: None,
            safe_to_repeat: true,
        },
        &[
            ("Action", "GetCallerIdentity".to_string()),
            ("Version", STS_VERSION.to_string()),
        ],
    )
    .await?;
    let account = read_tag(&text, "Account");
    if account.is_empty() {
        return Err(CloudError::settings(
            "AWS did not say which account the credential belongs to.",
        ));
    }
    Ok(AwsCallerIdentity {
        account,
        arn: read_tag(&text, "Arn"),
    })
}

/// How a connection signs in, for its steps.
#[derive(Debug)]
pub struct AwsCall {
    keys: AwsKeys,
    region: String,
    /// "The role" or "The access key": who may not call what AWS refused.
    subject: &'static str,
}

impl AwsCall {
    /// The keys the connection's calls are signed with.
    pub fn keys(&self) -> &AwsKeys {
        &self.keys
    }

    /// `"The role"` or `"The access key"`: who may not call what AWS refused.
    pub fn subject(&self) -> &'static str {
        self.subject
    }
}

fn is_role(settings: &ConnectionSettings) -> bool {
    settings.config_text("authMethod") != "aws-access-key"
}

/// Whether the connection reads every account of an AWS Organization.
pub fn is_organization(settings: &ConnectionSettings) -> bool {
    settings.config_text("readScope") == "organization" && is_role(settings)
}

/// The role a member account is read with: the same role, by name, in that account.
pub fn role_for_account(role_arn: &str, account: &str) -> String {
    let marker = ":role/";
    let Some(index) = role_arn.find(marker) else {
        return role_arn.to_string();
    };
    if account.is_empty() || role_arn.contains(&format!("::{account}:")) {
        return role_arn.to_string();
    }
    let partition = role_arn.split(':').nth(1).unwrap_or("aws");
    format!(
        "arn:{partition}:iam::{account}:role/{}",
        role_arn.get(index + marker.len()..).unwrap_or("")
    )
}

/// Signs in as the connection says (Node's `signIn`).
pub async fn sign_in(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    region: &str,
    account: &str,
) -> Result<AwsCall, CloudError> {
    if !is_role(settings) {
        if settings.config_text("readScope") == "organization" {
            return Err(CloudError::settings(
                "An organization is read through a role in each account: sign in with an IAM role.",
            ));
        }
        let access_key_id = {
            let configured = settings.config_text("accessKeyId");
            if configured.is_empty() {
                settings.secret_text("accessKeyId")
            } else {
                configured
            }
        };
        let secret_access_key = settings.secret_text("secretAccessKey");
        if access_key_id.is_empty() {
            return Err(CloudError::settings("Access key ID is required."));
        }
        if secret_access_key.is_empty() {
            return Err(CloudError::settings("Secret access key is required."));
        }
        return Ok(AwsCall {
            keys: AwsKeys {
                access_key_id,
                secret_access_key,
                session_token: None,
            },
            region: region.to_string(),
            subject: "The access key",
        });
    }
    let configured_role = settings.config_text("roleArn");
    if !is_role_arn(&configured_role) {
        return Err(CloudError::settings(
            "Role ARN must be an IAM role ARN such as arn:aws:iam::123456789012:role/OneUptimeReadOnly.",
        ));
    }
    let role_arn = if is_organization(settings) {
        role_for_account(&configured_role, account)
    } else {
        configured_role
    };
    let keys = assume_role(clouds, settings, &role_arn).await?;
    Ok(AwsCall {
        keys,
        region: region.to_string(),
        subject: "The role",
    })
}

fn describe_role_failure(error: CloudError, check: bool) -> CloudError {
    let (kind, message) = match error.kind {
        FailureKind::RateLimited => (
            error.kind,
            if check {
                words::CHECK_RATE_LIMITED
            } else {
                words::SIGN_IN_RATE_LIMITED
            },
        ),
        FailureKind::Unavailable => (
            error.kind,
            if check {
                words::CHECK_UNANSWERED
            } else {
                words::SIGN_IN_UNANSWERED
            },
        ),
        FailureKind::Authentication => {
            (FailureKind::Unavailable, words::SERVER_CREDENTIALS_REFUSED)
        }
        FailureKind::Permission => (
            error.kind,
            if check {
                words::CHECK_FAILED
            } else {
                words::SIGN_IN_NOT_PERMITTED
            },
        ),
        _ => (
            error.kind,
            if check {
                words::CHECK_FAILED
            } else {
                words::SIGN_IN_REFUSED
            },
        ),
    };
    tracing::warn!(
        "Cloud savings: AWS role {}: {}",
        if check {
            "check failed"
        } else {
            "sign-in failed"
        },
        error.message
    );
    CloudError {
        message: message.to_string(),
        kind,
        status: error.status,
        body: error.body,
    }
}

async fn request_role_session(
    clouds: &Clouds,
    server: &AwsKeys,
    region: &str,
    fields: Vec<(&str, String)>,
    step: &str,
) -> Result<String, CloudError> {
    send(
        clouds,
        &Query {
            keys: server,
            service: "sts",
            region,
            step,
            // A sign-in hands out a session and changes nothing.
            url: None,
            safe_to_repeat: true,
        },
        &fields,
    )
    .await
}

/// Signs in to the role with the project's own external id, once a check found that the
/// role refuses any other (Node's `assumeRole`). Sessions and verdicts are kept in this
/// process: a session until five minutes before it ends, a pass for a day, a refusal for
/// an hour.
async fn assume_role(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    role_arn: &str,
) -> Result<AwsKeys, CloudError> {
    let project_id = settings.project_id.to_string();
    let key = format!("{}|{}|{role_arn}", project_id, settings.connection_id);
    let now = Utc::now();
    if let Some(keys) = clouds
        .aws_sessions
        .lock()
        .get(&key)
        .and_then(|(keys, until)| {
            (*until - ChronoDuration::seconds(SESSION_REUSE_MARGIN_SECONDS) > now)
                .then(|| keys.clone())
        })
    {
        return Ok(keys);
    }
    let region = sts_region(settings);
    let server = clouds.aws_server_keys(region).await.map_err(|reason| {
        tracing::warn!(
            "Cloud savings: this OneUptime could not sign in to a customer's AWS role: it has no Cloud Connect access key (CLOUD_CONNECT_AWS_ACCESS_KEY_ID), and its own AWS credentials did not work. {reason}"
        );
        CloudError::settings(words::NO_SERVER_IDENTITY)
    })?;
    let session_name = role_session_name(&settings.connection_id.to_string());
    let kept = clouds
        .aws_role_checks
        .lock()
        .get(&key)
        .and_then(|(verdict, at)| {
            let lifetime = match verdict {
                RoleVerdict::RequiresExternalId => ROLE_CHECK_PASS_SECONDS,
                RoleVerdict::TakesAnyExternalId => ROLE_CHECK_REFUSAL_SECONDS,
            };
            (at.elapsed().as_secs() < lifetime).then_some(*verdict)
        });
    if kept == Some(RoleVerdict::TakesAnyExternalId) {
        return Err(CloudError::settings(role_without_external_id_message(
            &project_id,
        )));
    }
    let mut checked_now = false;
    if kept.is_none() {
        let probe_id = format!("oneuptime-{}", hex::encode(rand::random::<[u8; 16]>()));
        let probe = request_role_session(
            clouds,
            &server,
            region,
            vec![
                ("Action", "AssumeRole".to_string()),
                ("Version", STS_VERSION.to_string()),
                ("RoleArn", role_arn.to_string()),
                ("RoleSessionName", session_name.clone()),
                ("ExternalId", probe_id),
                ("DurationSeconds", ROLE_CHECK_SESSION_SECONDS.to_string()),
                ("Policy", ROLE_CHECK_SESSION_POLICY.to_string()),
            ],
            "role check",
        )
        .await;
        match probe {
            Ok(_) => {
                tracing::warn!(
                    "Cloud savings: role {role_arn} (project {project_id}, connection {}) let this OneUptime sign in with an external id no project has, so it is not used: its trust policy needs the sts:ExternalId condition. The session AWS handed out was dropped unread.",
                    settings.connection_id
                );
                clouds
                    .aws_role_checks
                    .lock()
                    .insert(key, (RoleVerdict::TakesAnyExternalId, Instant::now()));
                return Err(CloudError::settings(role_without_external_id_message(
                    &project_id,
                )));
            }
            Err(error) if error_code(&error.body) == TRUST_REFUSAL_CODE => {
                checked_now = true;
            }
            Err(error) => return Err(describe_role_failure(error, true)),
        }
    }
    let issued_at = Utc::now();
    let text = request_role_session(
        clouds,
        &server,
        region,
        vec![
            ("Action", "AssumeRole".to_string()),
            ("Version", STS_VERSION.to_string()),
            ("RoleArn", role_arn.to_string()),
            ("RoleSessionName", session_name),
            ("ExternalId", external_id_for_project(&project_id)),
            ("DurationSeconds", ROLE_SESSION_SECONDS.to_string()),
        ],
        "role sign-in",
    )
    .await
    .map_err(|error| describe_role_failure(error, false))?;
    let access_key_id = read_tag(&text, "AccessKeyId");
    let secret_access_key = read_tag(&text, "SecretAccessKey");
    let session_token = read_tag(&text, "SessionToken");
    if access_key_id.is_empty() || secret_access_key.is_empty() || session_token.is_empty() {
        return Err(CloudError {
            message: words::NO_CREDENTIALS_RETURNED.to_string(),
            kind: FailureKind::Other,
            status: None,
            body: String::new(),
        });
    }
    if checked_now {
        clouds.aws_role_checks.lock().insert(
            key.clone(),
            (RoleVerdict::RequiresExternalId, Instant::now()),
        );
    }
    let until = DateTime::parse_from_rfc3339(&read_tag(&text, "Expiration"))
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|_| issued_at + ChronoDuration::seconds(ROLE_SESSION_SECONDS));
    if !settings.connection_id.is_nil() {
        if let Some(cache) = clouds.cache.as_deref() {
            remember_aws_session(
                cache,
                RememberAwsSession {
                    project_id: &project_id,
                    connection_id: &settings.connection_id.to_string(),
                    role_arn,
                    purpose: AwsRolePurpose::CloudConnect,
                    access_key_id: &access_key_id,
                    issued_at_ms: issued_at.timestamp_millis(),
                    expires_at_ms: until.timestamp_millis(),
                },
                Utc::now(),
            )
            .await;
        }
    }
    let keys = AwsKeys {
        access_key_id,
        secret_access_key,
        session_token: Some(session_token),
    };
    clouds
        .aws_sessions
        .lock()
        .insert(key, (keys.clone(), until));
    Ok(keys)
}

/// AWS refused the call: which permission, and how the connection grants it - a resize
/// only once its Savings actions resize too.
fn explain(error: CloudError, call: &AwsCall, iam_action: &str, what: &str) -> CloudError {
    if error.kind != FailureKind::Permission {
        return error;
    }
    let level = if matches!(
        iam_action,
        "ec2:ModifyInstanceAttribute" | "rds:ModifyDBInstance"
    ) {
        "\"Stop, start, clean up and resize\""
    } else {
        "on"
    };
    CloudError {
        message: format!(
            "AWS refused {iam_action} on {what}: {} may not call it. Set the connection's Savings actions to {level}, and run its setup command again.",
            call.subject.to_lowercase()
        ),
        ..error
    }
}

async fn query(
    clouds: &Clouds,
    call: &AwsCall,
    service: &str,
    step: &str,
    safe_to_repeat: bool,
    fields: Vec<(&str, String)>,
) -> Result<String, CloudError> {
    let version = if service == "ec2" {
        EC2_VERSION
    } else {
        RDS_VERSION
    };
    let mut all = vec![("Version", version.to_string())];
    all.extend(fields);
    send(
        clouds,
        &Query {
            keys: &call.keys,
            service,
            region: &call.region,
            step,
            url: None,
            safe_to_repeat,
        },
        &all,
    )
    .await
}

/// The tags put on what a step makes (`tagsOn`): the first 50, as AWS takes them.
fn tags_on(resource_type: &str, tags: &[(String, String)]) -> Vec<(String, String)> {
    let mut fields = vec![(
        "TagSpecification.1.ResourceType".to_string(),
        resource_type.to_string(),
    )];
    for (index, (key, value)) in tags.iter().take(50).enumerate() {
        let n = index + 1;
        fields.push((format!("TagSpecification.1.Tag.{n}.Key"), key.clone()));
        fields.push((format!("TagSpecification.1.Tag.{n}.Value"), value.clone()));
    }
    fields
}

/// The first element named `tag` among `xml`'s own children, or "".
fn child(xml: &str, tag: &str) -> String {
    read_children(xml, tag)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// The first `<item>` of the first `<set>` of an answer, or `None`.
fn first_item(text: &str, set: &str) -> Option<String> {
    let sets = read_tags(text, set);
    read_tags(sets.first().map(String::as_str).unwrap_or(""), "item")
        .into_iter()
        .next()
}

/// A whole number AWS wrote, or 0 (Node's `Number(... || 0)`).
fn whole_number(text: &str) -> i64 {
    text.trim().parse::<i64>().unwrap_or(0)
}

/// An EC2 instance, as a step reads it.
struct Ec2Instance {
    /// `running`, `stopped`, ...
    state: String,
    /// `m5.large`, ...
    instance_type: String,
}

/// An instance, or `None` when it is gone.
async fn describe_instance(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<Ec2Instance>, CloudError> {
    let text = match query(
        clouds,
        call,
        "ec2",
        "instance request",
        true,
        vec![
            ("Action", "DescribeInstances".to_string()),
            ("InstanceId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "InvalidInstanceID.NotFound" => return Ok(None),
        Err(error) => {
            return Err(explain(
                error,
                call,
                "ec2:DescribeInstances",
                &format!("instance {id}"),
            ))
        }
    };
    let Some(item) = first_item(&text, "instancesSet") else {
        return Ok(None);
    };
    let state = read_tags(&item, "instanceState");
    Ok(Some(Ec2Instance {
        state: read_tag(state.first().map(String::as_str).unwrap_or(""), "name"),
        instance_type: child(&item, "instanceType"),
    }))
}

async fn change_instance_state(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
    stop: bool,
) -> Result<(), CloudError> {
    let verb = if stop {
        "StopInstances"
    } else {
        "StartInstances"
    };
    match query(
        clouds,
        call,
        "ec2",
        if stop {
            "instance stop"
        } else {
            "instance start"
        },
        true,
        vec![
            ("Action", verb.to_string()),
            ("InstanceId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(error) if error_code(&error.body) == "UnsupportedOperation" => {
            Err(CloudError::settings(format!(
                "AWS cannot {} instance {id} now. {}",
                if stop { "stop" } else { "start" },
                error_message(&error.body)
            )))
        }
        Err(error) => Err(explain(
            error,
            call,
            if stop {
                "ec2:StopInstances"
            } else {
                "ec2:StartInstances"
            },
            &format!("instance {id}"),
        )),
    }
}

fn instance_gone(id: &str) -> CloudError {
    CloudError::settings(format!(
        "Instance {id} was not found: it may have been terminated."
    ))
}

/// An instance that is there: not gone, terminated or being terminated.
fn live(instance: Option<Ec2Instance>) -> Option<Ec2Instance> {
    instance.filter(|i| i.state != "terminated" && i.state != "shutting-down")
}

async fn stop_instance(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(instance) = live(describe_instance(clouds, call, id).await?) else {
        return Err(instance_gone(id));
    };
    if instance.state == "stopped" || instance.state == "stopping" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Instance {id} was already stopped; nothing changed."),
        ));
    }
    change_instance_state(clouds, call, id, true).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Stopped instance {id}. Its disks are kept, and it can be started again."),
    ))
}

async fn start_instance(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(instance) = live(describe_instance(clouds, call, id).await?) else {
        return Err(instance_gone(id));
    };
    if instance.state == "running" || instance.state == "pending" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Instance {id} was already running; nothing changed."),
        ));
    }
    if instance.state == "stopping" {
        return Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for instance {id} to stop."),
        ));
    }
    change_instance_state(clouds, call, id, false).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Started instance {id} again."),
    ))
}

/// An instance resized to `to`, in its steps: stopped first when it runs, its type
/// changed, and started again when it ran. A resize that fails never leaves a running
/// instance stopped.
async fn resize_instance(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
    to: &str,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let mut progress = run.progress.clone();
    loop {
        let step = match kept_text(&progress, "step") {
            "" => "start".to_string(),
            step => step.to_string(),
        };
        let previous = kept_text(&progress, "previous").to_string();
        let was_running = progress.get("wasRunning") == Some(&Value::Bool(true));
        match step.as_str() {
            "start" => {
                let Some(instance) = live(describe_instance(clouds, call, id).await?) else {
                    return Err(instance_gone(id));
                };
                if instance.instance_type == to {
                    return Ok(StepOutcome::done(
                        &progress,
                        false,
                        format!("Instance {id} was already {to}; nothing changed."),
                    ));
                }
                let runs = instance.state == "running" || instance.state == "pending";
                if previous.is_empty() {
                    progress.insert("previous".into(), json!(instance.instance_type));
                }
                progress.insert("wasRunning".into(), json!(runs));
                if runs {
                    change_instance_state(clouds, call, id, true).await?;
                    progress.insert("step".into(), json!("wait-stopped"));
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!("Stopping instance {id} to resize it to {to}."),
                    ));
                }
                let next = if instance.state == "stopping" {
                    "wait-stopped"
                } else {
                    "modify"
                };
                progress.insert("step".into(), json!(next));
            }
            "wait-stopped" => {
                let Some(instance) = describe_instance(clouds, call, id).await? else {
                    return Err(instance_gone(id));
                };
                if instance.state != "stopped" {
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!("Waiting for instance {id} to stop."),
                    ));
                }
                progress.insert("step".into(), json!("modify"));
            }
            "modify" => {
                let modified = query(
                    clouds,
                    call,
                    "ec2",
                    "instance type update",
                    // Sets the type to one value: sent again, it sets the same.
                    true,
                    vec![
                        ("Action", "ModifyInstanceAttribute".to_string()),
                        ("InstanceId", id.to_string()),
                        ("InstanceType.Value", to.to_string()),
                    ],
                )
                .await;
                if let Err(error) = modified {
                    // Never leave a running instance stopped because its resize failed.
                    if was_running {
                        change_instance_state(clouds, call, id, false).await?;
                    }
                    if error_code(&error.body) == "InvalidParameterValue" {
                        return Err(CloudError::settings(format!(
                            "AWS would not make instance {id} a {to}, so it was left {}{}. {}",
                            if previous.is_empty() {
                                "the size it was".to_string()
                            } else {
                                format!("a {previous}")
                            },
                            if was_running {
                                " and started again"
                            } else {
                                ""
                            },
                            error_message(&error.body)
                        )));
                    }
                    return Err(explain(
                        error,
                        call,
                        "ec2:ModifyInstanceAttribute",
                        &format!("instance {id}"),
                    ));
                }
                if !was_running {
                    return Ok(StepOutcome::done(
                        &progress,
                        true,
                        format!(
                            "Resized instance {id} from {previous} to {to}. It was stopped, and is left stopped."
                        ),
                    ));
                }
                progress.insert("step".into(), json!("start-again"));
            }
            "start-again" => {
                change_instance_state(clouds, call, id, false).await?;
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    format!("Resized instance {id} from {previous} to {to}, and started it again."),
                ));
            }
            _ => {
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    format!("Resized instance {id} to {to}."),
                ))
            }
        }
    }
}

/// An RDS DB instance, as a step reads it.
struct RdsInstance {
    /// `available`, `stopped`, ...
    status: String,
    /// `db.m5.large`, ...
    instance_class: String,
}

/// A database, or `None` when it is gone.
async fn describe_database(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<RdsInstance>, CloudError> {
    let text = match query(
        clouds,
        call,
        "rds",
        "database request",
        true,
        vec![
            ("Action", "DescribeDBInstances".to_string()),
            ("DBInstanceIdentifier", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "DBInstanceNotFound" => return Ok(None),
        Err(error) => {
            return Err(explain(
                error,
                call,
                "rds:DescribeDBInstances",
                &format!("database {id}"),
            ))
        }
    };
    let instances = read_tags(&text, "DBInstance");
    let Some(instance) = instances.first() else {
        return Ok(None);
    };
    Ok(Some(RdsInstance {
        status: child(instance, "DBInstanceStatus"),
        instance_class: child(instance, "DBInstanceClass"),
    }))
}

async fn change_database_state(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
    stop: bool,
) -> Result<(), CloudError> {
    let verb = if stop {
        "StopDBInstance"
    } else {
        "StartDBInstance"
    };
    match query(
        clouds,
        call,
        "rds",
        if stop {
            "database stop"
        } else {
            "database start"
        },
        false,
        vec![
            ("Action", verb.to_string()),
            ("DBInstanceIdentifier", id.to_string()),
        ],
    )
    .await
    {
        Ok(_) => Ok(()),
        Err(error)
            if matches!(
                error_code(&error.body).as_str(),
                "InvalidDBInstanceState"
                    | "InvalidDBInstanceStateFault"
                    | "InvalidParameterCombination"
                    | "InvalidDBClusterStateFault"
            ) =>
        {
            Err(CloudError::settings(format!(
                "AWS cannot {} database {id} now. {}",
                if stop { "stop" } else { "start" },
                error_message(&error.body)
            )))
        }
        Err(error) => Err(explain(
            error,
            call,
            if stop {
                "rds:StopDBInstance"
            } else {
                "rds:StartDBInstance"
            },
            &format!("database {id}"),
        )),
    }
}

fn database_gone(id: &str) -> CloudError {
    CloudError::settings(format!(
        "Database {id} was not found: it may have been deleted."
    ))
}

async fn stop_database(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(database) = describe_database(clouds, call, id).await? else {
        return Err(database_gone(id));
    };
    let status = database.status;
    if status == "stopped" || status == "stopping" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Database {id} was already stopped; nothing changed."),
        ));
    }
    if status != "available" {
        return Err(CloudError::settings(format!(
            "Database {id} is {status}, so it cannot be stopped now. Try again once it is available."
        )));
    }
    change_database_state(clouds, call, id, true).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Stopped database {id}. Its data is kept; AWS starts it again after seven days."),
    ))
}

async fn start_database(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(database) = describe_database(clouds, call, id).await? else {
        return Err(database_gone(id));
    };
    let status = database.status;
    if status == "available" || status == "starting" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Database {id} was already running; nothing changed."),
        ));
    }
    if status == "stopping" {
        return Ok(StepOutcome::waiting(
            run.progress,
            format!("Waiting for database {id} to stop."),
        ));
    }
    change_database_state(clouds, call, id, false).await?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Started database {id} again."),
    ))
}

/// A database's class changed to `to`, at once: RDS restarts it within minutes.
async fn resize_database(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
    to: &str,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(database) = describe_database(clouds, call, id).await? else {
        return Err(database_gone(id));
    };
    if database.instance_class == to {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Database {id} was already {to}; nothing changed."),
        ));
    }
    if database.status != "available" {
        return Err(CloudError::settings(format!(
            "Database {id} is {}, so it cannot be resized now. Try again once it is available.",
            database.status
        )));
    }
    let modified = query(
        clouds,
        call,
        "rds",
        "database class update",
        true,
        vec![
            ("Action", "ModifyDBInstance".to_string()),
            ("DBInstanceIdentifier", id.to_string()),
            ("DBInstanceClass", to.to_string()),
            ("ApplyImmediately", "true".to_string()),
        ],
    )
    .await;
    if let Err(error) = modified {
        if matches!(
            error_code(&error.body).as_str(),
            "InvalidParameterCombination" | "InvalidParameterValue"
        ) {
            return Err(CloudError::settings(format!(
                "AWS would not make database {id} a {to}. {}",
                error_message(&error.body)
            )));
        }
        return Err(explain(
            error,
            call,
            "rds:ModifyDBInstance",
            &format!("database {id}"),
        ));
    }
    let mut progress = run.progress.clone();
    progress.insert("previous".into(), json!(database.instance_class));
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Resizing database {id} from {} to {to}: it restarts in the next few minutes.",
            database.instance_class
        ),
    ))
}

/// An EBS volume, as a step reads it.
struct EbsVolume {
    /// `available`, `in-use`, ...
    state: String,
    volume_type: String,
    /// GiB.
    size: i64,
    iops: i64,
    /// MiB/s.
    throughput: i64,
    zone: String,
    encrypted: bool,
    kms_key_id: String,
    /// Its tags but AWS's own (`aws:...`), which nobody can set.
    tags: Vec<(String, String)>,
}

/// A volume, or `None` when it is gone.
async fn describe_volume(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<EbsVolume>, CloudError> {
    let text = match query(
        clouds,
        call,
        "ec2",
        "volume request",
        true,
        vec![
            ("Action", "DescribeVolumes".to_string()),
            ("VolumeId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "InvalidVolume.NotFound" => return Ok(None),
        Err(error) => {
            return Err(explain(
                error,
                call,
                "ec2:DescribeVolumes",
                &format!("volume {id}"),
            ))
        }
    };
    let Some(item) = first_item(&text, "volumeSet") else {
        return Ok(None);
    };
    let tag_sets = read_tags(&item, "tagSet");
    let tags = read_tags(tag_sets.first().map(String::as_str).unwrap_or(""), "item")
        .iter()
        .map(|tag| (child(tag, "key"), child(tag, "value")))
        .filter(|(key, _)| !key.is_empty() && !key.starts_with("aws:"))
        .collect();
    Ok(Some(EbsVolume {
        state: child(&item, "status"),
        volume_type: child(&item, "volumeType"),
        size: whole_number(&child(&item, "size")),
        iops: whole_number(&child(&item, "iops")),
        throughput: whole_number(&child(&item, "throughput")),
        zone: child(&item, "availabilityZone"),
        encrypted: child(&item, "encrypted") == "true",
        kms_key_id: child(&item, "kmsKeyId"),
        tags,
    }))
}

/// The IOPS and throughput gp2 gave a volume of `size_gib`, at gp3's floor at least: a
/// volume moved to gp3 is never slower than it was (`getGp3Performance`).
pub fn gp3_performance(size_gib: i64) -> (i64, i64) {
    let gp2_iops = (size_gib.saturating_mul(3)).clamp(100, GP2_MAX_IOPS);
    let iops = gp2_iops.max(GP3_BASE_IOPS);
    let throughput = if size_gib > GP2_HIGH_THROUGHPUT_FROM_GIB {
        250
    } else {
        125
    };
    (iops, throughput)
}

async fn modify_volume_type(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
    fields: Vec<(&str, String)>,
) -> Result<(), CloudError> {
    let mut all = vec![
        ("Action", "ModifyVolume".to_string()),
        ("VolumeId", id.to_string()),
    ];
    all.extend(fields);
    let Err(error) = query(clouds, call, "ec2", "volume type update", false, all).await else {
        return Ok(());
    };
    let code = error_code(&error.body);
    let message = error_message(&error.body);
    if code.contains("ModificationRate") || message.to_lowercase().contains("6 hours") {
        return Err(CloudError::settings(format!(
            "EBS changes a volume once every six hours, and volume {id} was changed less than six hours ago. Try again later."
        )));
    }
    if code == "IncorrectModificationState" {
        return Err(CloudError::settings(format!(
            "Volume {id} is still being changed by its last modification. Try again once it has finished."
        )));
    }
    Err(explain(
        error,
        call,
        "ec2:ModifyVolume",
        &format!("volume {id}"),
    ))
}

/// A volume's type changed to `to` (gp2 to gp3, and back), as fast as it was.
async fn change_volume_type(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
    to: &str,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let Some(volume) = describe_volume(clouds, call, id).await? else {
        return Err(CloudError::settings(format!(
            "Volume {id} was not found: it may have been deleted."
        )));
    };
    if volume.volume_type == to {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Volume {id} was already {to}; nothing changed."),
        ));
    }
    let mut fields = vec![("VolumeType", to.to_string())];
    let mut detail = String::new();
    if to == "gp3" {
        let (iops, throughput) = gp3_performance(volume.size);
        fields.push(("Iops", iops.to_string()));
        fields.push(("Throughput", throughput.to_string()));
        detail = format!(
            " with {iops}{NO_BREAK_SPACE}IOPS and {throughput}{NO_BREAK_SPACE}MiB/s, as fast as it was"
        );
    }
    modify_volume_type(clouds, call, id, fields).await?;
    let mut progress = run.progress.clone();
    progress.insert("previous".into(), json!(volume.volume_type));
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Changed volume {id} from {} to {to}{detail}. It stays in use while EBS changes it.",
            volume.volume_type
        ),
    ))
}

/// A snapshot's state (`pending`, `completed`, `error`), or `None` when it is gone.
async fn describe_snapshot_state(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<String>, CloudError> {
    let text = match query(
        clouds,
        call,
        "ec2",
        "snapshot request",
        true,
        vec![
            ("Action", "DescribeSnapshots".to_string()),
            ("SnapshotId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "InvalidSnapshot.NotFound" => return Ok(None),
        Err(error) => {
            return Err(explain(
                error,
                call,
                "ec2:DescribeSnapshots",
                &format!("snapshot {id}"),
            ))
        }
    };
    Ok(first_item(&text, "snapshotSet").map(|item| child(&item, "status")))
}

/// An unattached volume deleted, in its steps: read it (still unattached), its final
/// snapshot made and waited for, then the delete. What it was is kept, to make it again
/// from the snapshot.
async fn delete_volume(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let mut progress = run.progress.clone();
    loop {
        let step = match kept_text(&progress, "step") {
            "" => "start".to_string(),
            step => step.to_string(),
        };
        let snapshot_id = kept_text(&progress, "snapshotId").to_string();
        match step.as_str() {
            "start" => {
                let Some(volume) = describe_volume(clouds, call, id).await? else {
                    return Ok(StepOutcome::done(
                        &progress,
                        false,
                        format!("Volume {id} was already deleted; nothing changed."),
                    ));
                };
                if volume.state != "available" {
                    return Err(CloudError::settings(format!(
                        "Volume {id} is {} now, so it was not deleted.",
                        if volume.state == "in-use" {
                            "attached to an instance"
                        } else {
                            volume.state.as_str()
                        }
                    )));
                }
                let tags: Vec<String> = volume
                    .tags
                    .iter()
                    .map(|(key, value)| json!([key, value]).to_string())
                    .collect();
                progress.insert(
                    "disk".into(),
                    json!({
                        "zone": volume.zone,
                        "volumeType": volume.volume_type,
                        "size": volume.size,
                        "iops": volume.iops,
                        "throughput": volume.throughput,
                        "encrypted": volume.encrypted,
                        "kmsKeyId": volume.kms_key_id,
                        "tags": tags,
                    }),
                );
                let next = if run.final_snapshot {
                    "snapshot"
                } else {
                    "delete"
                };
                progress.insert("step".into(), json!(next));
            }
            "snapshot" => {
                let mut fields = vec![
                    ("Action".to_string(), "CreateSnapshot".to_string()),
                    ("VolumeId".to_string(), id.to_string()),
                    (
                        "Description".to_string(),
                        format!(
                            "Final snapshot OneUptime took before deleting {id} (savings action {}).",
                            run.action_id
                        ),
                    ),
                ];
                fields.extend(tags_on(
                    "snapshot",
                    &[
                        ("Name".to_string(), final_snapshot_name(id, run.action_id)),
                        (ACTION_TAG_KEY.to_string(), run.action_id.to_string()),
                    ],
                ));
                let text = query(
                    clouds,
                    call,
                    "ec2",
                    "final snapshot",
                    false,
                    fields
                        .iter()
                        .map(|(key, value)| (key.as_str(), value.clone()))
                        .collect(),
                )
                .await
                .map_err(|error| {
                    explain(error, call, "ec2:CreateSnapshot", &format!("volume {id}"))
                })?;
                let snapshot_id = read_tag(&text, "snapshotId");
                if snapshot_id.is_empty() {
                    return Err(CloudError::settings(format!(
                        "AWS did not say which snapshot it made of volume {id}, so the volume was not deleted."
                    )));
                }
                progress.insert("snapshotId".into(), json!(snapshot_id));
                progress.insert("step".into(), json!("wait-snapshot"));
                return Ok(StepOutcome::waiting(
                    &progress,
                    format!("Taking a final snapshot of volume {id} ({snapshot_id}) before deleting it."),
                ));
            }
            "wait-snapshot" => {
                let state = describe_snapshot_state(clouds, call, &snapshot_id).await?;
                let Some(state) = state.filter(|state| state != "error") else {
                    return Err(CloudError::settings(format!(
                        "The final snapshot of volume {id} failed, so the volume was not deleted."
                    )));
                };
                if state != "completed" {
                    return Ok(StepOutcome::waiting(
                        &progress,
                        format!(
                            "Waiting for the final snapshot of volume {id} ({snapshot_id}) to complete."
                        ),
                    ));
                }
                progress.insert("step".into(), json!("delete"));
            }
            _ => {
                let deleted = query(
                    clouds,
                    call,
                    "ec2",
                    "volume delete",
                    false,
                    vec![
                        ("Action", "DeleteVolume".to_string()),
                        ("VolumeId", id.to_string()),
                    ],
                )
                .await;
                if let Err(error) = deleted {
                    return match error_code(&error.body).as_str() {
                        "InvalidVolume.NotFound" => Ok(StepOutcome::done(
                            &progress,
                            false,
                            format!("Volume {id} was already deleted; nothing changed."),
                        )),
                        "VolumeInUse" => Err(CloudError::settings(format!(
                            "Volume {id} was attached to an instance before it could be deleted, so it was kept."
                        ))),
                        _ => Err(explain(error, call, "ec2:DeleteVolume", &format!("volume {id}"))),
                    };
                }
                return Ok(StepOutcome::done(
                    &progress,
                    true,
                    if snapshot_id.is_empty() {
                        format!("Deleted volume {id}. No final snapshot was taken.")
                    } else {
                        format!(
                            "Deleted volume {id}, after a final snapshot ({snapshot_id}) it can be made again from."
                        )
                    },
                ));
            }
        }
    }
}

/// A deleted volume made again from its final snapshot, as it was.
async fn restore_volume(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let snapshot_id = kept_text(run.applied, "snapshotId");
    let disk = run
        .applied
        .get("disk")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if snapshot_id.is_empty() {
        return Err(CloudError::settings(
            "No final snapshot was taken before this disk was deleted, so it cannot be made again.",
        ));
    }
    let restored = kept_text(run.progress, "restoredId");
    if !restored.is_empty() {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!(
                "Volume {} was already made again, as {restored}.",
                run.target.id
            ),
        ));
    }
    let disk_text = |key: &str| truthy(disk.get(key)).map(js_string).unwrap_or_default();
    let disk_number = |key: &str| js_number(disk.get(key));
    let volume_type = match disk_text("volumeType") {
        text if text.is_empty() => "gp3".to_string(),
        text => text,
    };
    let zone = disk_text("zone");
    let mut fields: Vec<(String, String)> = vec![
        ("Action".into(), "CreateVolume".into()),
        ("AvailabilityZone".into(), zone.clone()),
        ("SnapshotId".into(), snapshot_id.to_string()),
        ("VolumeType".into(), volume_type.clone()),
        // The same restore asked twice makes one volume.
        (
            "ClientToken".into(),
            format!("oneuptime-restore-{}", run.action_id)
                .chars()
                .take(64)
                .collect(),
        ),
    ];
    if matches!(volume_type.as_str(), "io1" | "io2" | "gp3") && disk_number("iops") > 0.0 {
        fields.push((
            "Iops".into(),
            disk.get("iops").map(js_string).unwrap_or_default(),
        ));
    }
    if volume_type == "gp3" && disk_number("throughput") > 0.0 {
        fields.push((
            "Throughput".into(),
            disk.get("throughput").map(js_string).unwrap_or_default(),
        ));
    }
    let mut tags: Vec<(String, String)> = disk
        .get("tags")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| {
            let pair: Value = serde_json::from_str(tag.as_str()?).ok()?;
            match pair.as_array().map(Vec::as_slice) {
                Some([key, value]) => Some((js_string(key), js_string(value))),
                _ => None,
            }
        })
        .filter(|(key, _)| key != ACTION_TAG_KEY)
        .take(49)
        .collect();
    tags.push((ACTION_TAG_KEY.to_string(), run.action_id.to_string()));
    fields.extend(tags_on("volume", &tags));
    let text = query(
        clouds,
        call,
        "ec2",
        "volume restore",
        true,
        fields
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect(),
    )
    .await
    .map_err(|error| {
        explain(
            error,
            call,
            "ec2:CreateVolume",
            &format!("snapshot {snapshot_id}"),
        )
    })?;
    let restored_id = read_tag(&text, "volumeId");
    let mut progress = run.progress.clone();
    progress.insert("restoredId".into(), json!(restored_id));
    Ok(StepOutcome::done(
        &progress,
        true,
        format!(
            "Made volume {} again from its final snapshot {snapshot_id}, as {restored_id} in {}. Attach it where it was used.",
            run.target.id,
            if zone.is_empty() { "its zone" } else { zone.as_str() }
        ),
    ))
}

async fn delete_snapshot(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    if describe_snapshot_state(clouds, call, id).await?.is_none() {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Snapshot {id} was already deleted; nothing changed."),
        ));
    }
    let deleted = query(
        clouds,
        call,
        "ec2",
        "snapshot delete",
        false,
        vec![
            ("Action", "DeleteSnapshot".to_string()),
            ("SnapshotId", id.to_string()),
        ],
    )
    .await;
    if let Err(error) = deleted {
        if error_code(&error.body) == "InvalidSnapshot.InUse" {
            return Err(CloudError::settings(format!(
                "Snapshot {id} is used by an image (AMI), so it was kept. {}",
                error_message(&error.body)
            )));
        }
        return Err(explain(
            error,
            call,
            "ec2:DeleteSnapshot",
            &format!("snapshot {id}"),
        ));
    }
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!("Deleted snapshot {id}."),
    ))
}

async fn release_address(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let released_already = || {
        Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Address {id} was already released; nothing changed."),
        ))
    };
    let text = match query(
        clouds,
        call,
        "ec2",
        "address request",
        true,
        vec![
            ("Action", "DescribeAddresses".to_string()),
            ("AllocationId.1", id.to_string()),
        ],
    )
    .await
    {
        Ok(text) => text,
        Err(error) if error_code(&error.body) == "InvalidAllocationID.NotFound" => {
            return released_already()
        }
        Err(error) => {
            return Err(explain(
                error,
                call,
                "ec2:DescribeAddresses",
                &format!("address {id}"),
            ))
        }
    };
    let Some(item) = first_item(&text, "addressesSet") else {
        return released_already();
    };
    let public_ip = match child(&item, "publicIp") {
        ip if ip.is_empty() => id.to_string(),
        ip => ip,
    };
    if !child(&item, "associationId").is_empty() {
        let holder = [
            child(&item, "instanceId"),
            child(&item, "networkInterfaceId"),
        ]
        .into_iter()
        .find(|holder| !holder.is_empty())
        .unwrap_or_else(|| "a network interface".to_string());
        return Err(CloudError::settings(format!(
            "Address {public_ip} is associated with {holder} now, so it was not released."
        )));
    }
    query(
        clouds,
        call,
        "ec2",
        "address release",
        false,
        vec![
            ("Action", "ReleaseAddress".to_string()),
            ("AllocationId", id.to_string()),
        ],
    )
    .await
    .map_err(|error| {
        explain(
            error,
            call,
            "ec2:ReleaseAddress",
            &format!("address {public_ip}"),
        )
    })?;
    Ok(StepOutcome::done(
        run.progress,
        true,
        format!(
            "Released address {public_ip} ({id}). It goes back to AWS and cannot be had again."
        ),
    ))
}

fn expect_type(run: &Run<'_>, target_type: &str) -> Result<(), CloudError> {
    if run.target.target_type == target_type {
        return Ok(());
    }
    Err(CloudError::settings(format!(
        "OneUptime does not make a change of this kind to {}: {}.",
        run.target.id, run.kind
    )))
}

/// Makes one step of a change in AWS.
pub async fn apply(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let call = sign_in(clouds, settings, &run.target.location, &run.target.account).await?;
    match run.kind {
        STOP_INSTANCE => {
            expect_type(run, TYPE_INSTANCE)?;
            stop_instance(clouds, &call, run).await
        }
        STOP_DATABASE => {
            expect_type(run, TYPE_DATABASE)?;
            stop_database(clouds, &call, run).await
        }
        CHANGE_VOLUME_TYPE => {
            let to = needs(run.to, "which volume type to change to")?;
            expect_type(run, TYPE_VOLUME)?;
            change_volume_type(clouds, &call, run, to).await
        }
        DELETE_VOLUME => {
            expect_type(run, TYPE_VOLUME)?;
            delete_volume(clouds, &call, run).await
        }
        DELETE_SNAPSHOT => {
            expect_type(run, TYPE_SNAPSHOT)?;
            delete_snapshot(clouds, &call, run).await
        }
        RELEASE_ADDRESS => {
            expect_type(run, TYPE_ADDRESS)?;
            release_address(clouds, &call, run).await
        }
        RESIZE_INSTANCE => {
            let to = needs(run.to, "which size to resize to")?;
            expect_type(run, TYPE_INSTANCE)?;
            resize_instance(clouds, &call, run, to).await
        }
        RESIZE_DATABASE => {
            let to = needs(run.to, "which class to resize to")?;
            expect_type(run, TYPE_DATABASE)?;
            resize_database(clouds, &call, run, to).await
        }
        other => Err(not_made(PROVIDER_TITLE, other)),
    }
}

/// Takes one step of a change back in AWS: starts what was stopped, sizes or types back
/// what was resized or retyped, makes a deleted volume again from its final snapshot.
/// What cannot be undone says why. Its steps are its own (`run.progress`); what the change
/// did is `run.applied`.
pub async fn undo(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let call = sign_in(clouds, settings, &run.target.location, &run.target.account).await?;
    let previous = Some(kept_text(run.applied, "previous"));
    match run.kind {
        STOP_INSTANCE => {
            expect_type(run, TYPE_INSTANCE)?;
            start_instance(clouds, &call, run).await
        }
        STOP_DATABASE => {
            expect_type(run, TYPE_DATABASE)?;
            start_database(clouds, &call, run).await
        }
        CHANGE_VOLUME_TYPE => {
            let to = needs(previous, "what the volume's type was")?;
            expect_type(run, TYPE_VOLUME)?;
            change_volume_type(clouds, &call, run, to).await
        }
        DELETE_VOLUME => {
            expect_type(run, TYPE_VOLUME)?;
            restore_volume(clouds, &call, run).await
        }
        RESIZE_INSTANCE => {
            let to = needs(previous, "what the instance's size was")?;
            expect_type(run, TYPE_INSTANCE)?;
            resize_instance(clouds, &call, run, to).await
        }
        RESIZE_DATABASE => {
            let to = needs(previous, "what the database's class was")?;
            expect_type(run, TYPE_DATABASE)?;
            resize_database(clouds, &call, run, to).await
        }
        _ => Err(CloudError::settings(CANNOT_BE_UNDONE)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_external_id_is_nodes() {
        // `oneuptime-` + sha256("cloud-connection-aws-external-id:<id>")[..32], lower-cased.
        let id = external_id_for_project(" 6F9619FF-8B86-D011-B42D-00C04FC964FF ");
        assert_eq!(id.len(), "oneuptime-".len() + 32);
        assert_eq!(
            id,
            external_id_for_project("6f9619ff-8b86-d011-b42d-00c04fc964ff")
        );
        let digest = hex::encode(Sha256::digest(
            b"cloud-connection-aws-external-id:6f9619ff-8b86-d011-b42d-00c04fc964ff",
        ));
        assert_eq!(id, format!("oneuptime-{}", &digest[..32]));
        assert!(
            role_without_external_id_message("6f9619ff-8b86-d011-b42d-00c04fc964ff").contains(
                &format!(
                    "add \"Condition\":{{\"StringEquals\":{{\"sts:ExternalId\":\"{id}\"}}}} to"
                )
            )
        );
    }

    #[test]
    fn role_arns_and_session_names_are_nodes() {
        assert!(is_role_arn(
            "arn:aws:iam::123456789012:role/OneUptimeReadOnly"
        ));
        assert!(is_role_arn("arn:aws-cn:iam::123456789012:role/path/Name"));
        assert!(!is_role_arn("arn:aws:iam::123456789012:user/x"));
        assert!(!is_role_arn("arn:aws:iam::12345:role/x"));
        assert!(!is_role_arn("arn:aws:iam::123456789012:role/x/"));
        assert_eq!(
            role_session_name("6f9619ff-8b86-d011-b42d-00c04fc964ff"),
            "OneUptime-6f9619ff8b86d011b42d00c04fc964ff"
        );
        assert_eq!(
            role_for_account("arn:aws:iam::111111111111:role/Read", "222222222222"),
            "arn:aws:iam::222222222222:role/Read"
        );
        assert_eq!(
            role_for_account("arn:aws:iam::111111111111:role/Read", "111111111111"),
            "arn:aws:iam::111111111111:role/Read"
        );
    }

    #[test]
    fn errors_are_read_from_xml_and_json() {
        let xml = "<ErrorResponse><Error><Code>AccessDenied</Code><Message>no &amp; no</Message></Error></ErrorResponse>";
        assert_eq!(error_code(xml), "AccessDenied");
        assert_eq!(error_message(xml), "no & no");
        let json = r#"{"__type":"com.amazon#ThrottlingException","message":"slow"}"#;
        assert_eq!(error_code(json), "ThrottlingException");
        assert_eq!(error_message(json), "slow");
        let error = classify("instance stop", 403, xml, &[]);
        assert_eq!(error.kind, FailureKind::Permission);
        assert_eq!(
            error.message,
            "AWS instance stop failed with HTTP 403: AccessDenied: no & no"
        );
    }

    #[test]
    fn gp3_is_never_slower_than_gp2_was() {
        // 3 IOPS a GiB on gp2, 100 at least and 16,000 at most; 3,000 at least on gp3.
        assert_eq!(gp3_performance(8), (3000, 125));
        assert_eq!(gp3_performance(170), (3000, 125));
        assert_eq!(gp3_performance(171), (3000, 250));
        assert_eq!(gp3_performance(2000), (6000, 250));
        assert_eq!(gp3_performance(16000), (16000, 250));
    }

    #[test]
    fn what_a_step_makes_is_tagged_with_at_most_fifty_tags() {
        let tags: Vec<(String, String)> = (0..60)
            .map(|n| (format!("k{n}"), format!("v{n}")))
            .collect();
        let fields = tags_on("volume", &tags);
        assert_eq!(
            fields.first(),
            Some(&(
                "TagSpecification.1.ResourceType".to_string(),
                "volume".to_string()
            ))
        );
        assert_eq!(fields.len(), 1 + 50 * 2);
        assert_eq!(
            fields.last(),
            Some(&(
                "TagSpecification.1.Tag.50.Value".to_string(),
                "v49".to_string()
            ))
        );
    }

    #[test]
    fn a_refused_resize_names_the_setting_that_grants_it() {
        let call = AwsCall {
            keys: AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "secret".to_string(),
                session_token: None,
            },
            region: "us-east-1".to_string(),
            subject: "The role",
        };
        let refused = || CloudError {
            kind: FailureKind::Permission,
            ..CloudError::from_status("refused", 403, String::new())
        };
        assert_eq!(
            explain(refused(), &call, "ec2:ModifyInstanceAttribute", "instance i-1").message,
            "AWS refused ec2:ModifyInstanceAttribute on instance i-1: the role may not call it. Set the connection's Savings actions to \"Stop, start, clean up and resize\", and run its setup command again."
        );
        assert_eq!(
            explain(refused(), &call, "ec2:DeleteVolume", "volume vol-1").message,
            "AWS refused ec2:DeleteVolume on volume vol-1: the role may not call it. Set the connection's Savings actions to on, and run its setup command again."
        );
    }

    #[test]
    fn forms_are_encoded_as_aws_signs_them() {
        assert_eq!(
            form_encode(&[
                ("A b", "x/y~z".to_string()),
                ("Policy", "{\"a\":1}".to_string())
            ]),
            "A%20b=x%2Fy~z&Policy=%7B%22a%22%3A1%7D"
        );
    }
}
