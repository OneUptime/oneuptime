//! AWS (Node's `Cloud/AwsSavingsActions.ts`): an EC2 instance or an RDS database stopped
//! and started again, or resized and sized back; an EBS volume moved from gp2 to gp3 (as
//! fast as it was), or deleted after a final snapshot it is made again from; a snapshot
//! deleted; an Elastic IP released. Signed in as the connection says: with its access key,
//! or through its role with the project's own external id (`AwsSts.ts`), which is used
//! only once the role is seen to require it.

use super::cloud::{answer_to, json_answer, raw_answer_to, Answer, RawAnswer};
pub(super) use super::cloud::{
    final_snapshot_name, js_number, js_string, kept_text, scrub, split_list, truthy, CloudError,
    ConnectionSettings, FailureKind, StepOutcome, ACTION_TAG_KEY, NO_BREAK_SPACE,
};
pub(super) use super::clouds::{needs, not_made, Clouds, Run, CANNOT_BE_UNDONE};
pub(super) use super::plan::{
    CHANGE_VOLUME_TYPE, DELETE_SNAPSHOT, DELETE_VOLUME, RELEASE_ADDRESS, RESIZE_DATABASE,
    RESIZE_INSTANCE, STOP_DATABASE, STOP_INSTANCE,
};
pub(super) use super::target::{
    TYPE_ADDRESS, TYPE_DATABASE, TYPE_INSTANCE, TYPE_SNAPSHOT, TYPE_VOLUME,
};
pub(super) use super::xml::{read_children, read_tag, read_tags};
pub(super) use crate::cloud_reads::oneuptime_aws_sessions::{
    remember as remember_aws_session, AwsRolePurpose, RememberAwsSession,
};
pub(super) use chrono::{DateTime, Duration as ChronoDuration, Utc};
pub use ou_http_kit::is_aws_role_arn as is_role_arn;
pub(super) use ou_notifications::aws_role_checks::AwsRoleCheckVerdict;
pub(super) use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
pub(super) use serde_json::{json, Value};
pub(super) use sha2::{Digest, Sha256};

mod compute_database;
#[cfg(any(test, feature = "testkit"))]
pub mod fake_sts;
#[cfg(test)]
mod role_sign_in_tests;
mod storage_dispatch;
#[cfg(test)]
mod tests;

use compute_database::*;
pub use storage_dispatch::*;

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
    pub(super) const CHECK_RATE_LIMITED: &str = "AWS asked OneUptime to slow down while it checked that the role requires your project's external ID, so nothing was read through it. OneUptime tries again on the next read.";
    pub(super) const SIGN_IN_RATE_LIMITED: &str = "AWS asked OneUptime to slow down while it signed in to the role, so nothing was read through it. OneUptime tries again on the next read.";
    pub(super) const CHECK_UNANSWERED: &str = "AWS did not answer while OneUptime checked that the role requires your project's external ID, so nothing was read through it. OneUptime tries again on the next read.";
    pub(super) const SIGN_IN_UNANSWERED: &str = "AWS did not answer while OneUptime signed in to the role, so nothing was read through it. OneUptime tries again on the next read.";
    pub(super) const SERVER_CREDENTIALS_REFUSED: &str = "AWS did not take the credentials this OneUptime signs in to roles with, so it could not sign in to the role. That is not the role's setup: OneUptime tries again on the next read, and the server's log says why.";
    pub(super) const CHECK_FAILED: &str = "OneUptime could not check that the role requires your project's external ID, so it does not sign in to it. Check that the role ARN is right, then test the connection again.";
    pub(super) const SIGN_IN_NOT_PERMITTED: &str = "OneUptime could not sign in to the role. Check that the role exists and trusts OneUptime with your project's external ID: run the setup command again.";
    pub(super) const SIGN_IN_REFUSED: &str = "AWS did not let OneUptime sign in to the role. Check that the role ARN is right and that the role trusts OneUptime with your project's external ID: run the setup command again.";
    pub(super) const NO_CREDENTIALS_RETURNED: &str = "AWS did not return credentials for the role.";
    pub(super) const NO_SERVER_IDENTITY: &str = "This OneUptime has no AWS identity to sign in to the role with: no Cloud Connect access key is set, and the server's own AWS credentials did not work. The server's log says why. Connect with an access key instead.";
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

/// The STS Region for a connection: its first Region's partition's home.
/// The home STS Region of the partition a connection reads (Node's `getStsRegion`).
pub fn sts_region(settings: &ConnectionSettings) -> &'static str {
    let first = split_list(&settings.config_text("regions"))
        .into_iter()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if first.starts_with("cn-") {
        return "cn-north-1";
    }
    if first.starts_with("us-gov-") {
        return "us-gov-west-1";
    }
    let role_arn = settings.config_text("roleArn");
    if role_arn.starts_with("arn:aws-cn:") {
        "cn-north-1"
    } else if role_arn.starts_with("arn:aws-us-gov:") {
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
        let request = clouds
            .http
            .post(&url)
            .headers(headers)
            .header(reqwest::header::CONTENT_TYPE, "application/x-amz-json-1.1")
            .header("X-Amz-Target", target)
            .header(reqwest::header::ACCEPT, "application/json")
            .body(payload.clone());
        let answer = match answer_to(request).await {
            Ok(answer) => answer,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(provider_title, step, &error));
            }
        };
        let Answer { status, text, .. } = answer;
        if (200..300).contains(&status) {
            let parsed = json_answer(provider_title, step, text.as_bytes())?;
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
        let request = clouds
            .http
            .post(&url)
            .headers(headers)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded; charset=utf-8",
            )
            .header(reqwest::header::ACCEPT, "application/xml")
            .body(body.clone());
        let answer = match answer_to(request).await {
            Ok(answer) => answer,
            Err(error) => {
                if query.safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, query.step, &error));
            }
        };
        let Answer { status, text, .. } = answer;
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
        let request = clouds
            .http
            .post(&url)
            .headers(headers)
            .header(reqwest::header::ACCEPT, "application/json")
            .body(payload.clone());
        let answer = match answer_to(request).await {
            Ok(answer) => answer,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let Answer { status, text, .. } = answer;
        if (200..300).contains(&status) {
            return json_answer(PROVIDER_TITLE, step, text.as_bytes());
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
    loop {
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
        let answer = match raw_answer_to(req, max_body_bytes).await {
            Ok(answer) => answer,
            Err(error) => {
                if safe_to_repeat && attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let RawAnswer {
            status,
            headers,
            bytes,
        } = answer;
        if (200..300).contains(&status) {
            return Ok(AwsRestAnswer {
                status,
                headers,
                bytes,
            });
        }
        let error_type = headers
            .get("x-amzn-errortype")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(':').next().unwrap_or_default().trim().to_string())
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let code = Some(error_code(&text))
            .filter(|c| !c.is_empty())
            .unwrap_or(error_type);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || (transient && safe_to_repeat)) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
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
    loop {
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
        let request = clouds.http.get(&url).headers(headers);
        let answer = match raw_answer_to(request, Some(max_body_bytes)).await {
            Ok(answer) => answer,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable("AWS S3", step, &error));
            }
        };
        let RawAnswer { status, bytes, .. } = answer;
        if (200..300).contains(&status) {
            return Ok(bytes);
        }
        let text = String::from_utf8_lossy(&bytes);
        let code = error_code(&text);
        let throttled = THROTTLING_CODES.contains(&code.as_str()) || status == 429;
        let transient =
            TRANSIENT_CODES.contains(&code.as_str()) || matches!(status, 500 | 502 | 503 | 504);
        if (throttled || transient) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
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

/// Options controlling role assumption caching and `#10405` ExternalId verdict retention
/// (Node's `assumeRole({ noCache, keepsVerdict })`).
#[derive(Debug, Clone, Copy, Default)]
pub struct AssumeRoleOptions {
    /// Skip cached sessions and cached role verdicts so the `#10405` random-ExternalId probe
    /// always runs afresh (`noCache`).
    pub no_cache: bool,
    /// With `no_cache`, a test of a saved connection: what the check finds is kept all the same,
    /// so that every read of the connection, on every server, goes by it at once
    /// (`keepsVerdict`, `#10424`).
    pub keeps_verdict: bool,
}

/// Signs in as the connection says (Node's `signIn`).
pub async fn sign_in(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    region: &str,
    account: &str,
) -> Result<AwsCall, CloudError> {
    sign_in_with_options(
        clouds,
        settings,
        region,
        account,
        AssumeRoleOptions::default(),
    )
    .await
}

/// Signs in as the connection says with explicit caching / `#10405` probe options.
pub async fn sign_in_with_options(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    region: &str,
    account: &str,
    options: AssumeRoleOptions,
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
    let keys = assume_role_with_options(clouds, settings, &role_arn, options).await?;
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

/// A sign-in to one IAM role for one project ([`sign_in_to_role`]).
#[derive(Debug, Clone, Copy)]
pub struct RoleSignIn<'a> {
    /// The project: the role is signed in to with its own external id, and no other.
    pub project_id: &'a str,
    /// The connection that names the role; the nil id for one that is not saved. What is kept of a
    /// sign-in is kept for the project, the connection and the role together.
    pub connection_id: &'a str,
    /// The role.
    pub role_arn: &'a str,
    /// Where STS is asked: the home Region of the role's partition.
    pub region: &'a str,
    /// The project's own access key, for a role it signs in to itself; `None` signs in as this
    /// OneUptime.
    pub own_key: Option<&'a AwsKeys>,
}

impl RoleSignIn<'_> {
    /// What its check and its session are kept by. A session one access key got is not another's.
    fn key(&self) -> String {
        let key = format!(
            "{}|{}|{}",
            self.project_id, self.connection_id, self.role_arn
        );
        let Some(own) = self.own_key else {
            return key;
        };
        let mut digest = Sha256::new();
        for part in [
            own.access_key_id.as_str(),
            own.secret_access_key.as_str(),
            own.session_token.as_deref().unwrap_or(""),
        ] {
            digest.update(part.as_bytes());
            digest.update([0]);
        }
        format!("{key}|{}", hex::encode(digest.finalize()))
    }
}

/// A session of a role, to sign requests with.
#[derive(Debug, Clone)]
pub struct RoleSession {
    /// Its keys.
    pub keys: AwsKeys,
    /// From when to when it holds, for one that AWS handed out just now; `None` for a kept one.
    pub issued: Option<(DateTime<Utc>, DateTime<Utc>)>,
}

/// Why a role was not signed in to. What AWS answered names who asked: where that was this
/// OneUptime, it is for the log and never for the project.
#[derive(Debug, Clone)]
pub enum RoleSignInFailure {
    /// This OneUptime has no AWS identity to sign in with, and why.
    NoServerIdentity(String),
    /// The role lets OneUptime in with any external id, so for any project.
    TakesAnyExternalId,
    /// AWS did not say whether the role requires the project's external id.
    Check(CloudError),
    /// AWS did not let the key in to the role.
    SignIn(CloudError),
    /// AWS answered, and gave no credentials.
    NoSession,
}

async fn request_role_session(
    clouds: &Clouds,
    sign_in: &RoleSignIn<'_>,
    signer: &AwsKeys,
    fields: &[(&str, String)],
    step: &str,
) -> Result<String, CloudError> {
    let ask = |keys: AwsKeys| async move {
        let query = Query {
            keys: &keys,
            service: "sts",
            region: sign_in.region,
            step,
            // A sign-in hands out a session and changes nothing.
            url: None,
            safe_to_repeat: true,
        };
        send(clouds, &query, fields).await
    };
    if sign_in.own_key.is_some() {
        return ask(signer.clone()).await;
    }
    clouds.ask_aws_as_server(signer, sign_in.region, ask).await
}

/// Signs in to a role with the project's own external id. This OneUptime's identity signs in for
/// every project, so a role is used through it only once a check found that the role refuses any
/// other external id (Node's `assumeRole`): only AWS's refusal of the other id is a pass, and an
/// answer that says nothing of the role signs in to nothing, and the next read checks again.
/// What a check found is kept for every server (`AwsRoleChecks`). A project's own access key opens
/// what that project may open, and needs no such check.
///
/// A session is kept here, until five minutes before it ends, and is used only while the role's
/// last check is a pass.
///
/// # Errors
///
/// Why the role was not signed in to, for the caller to say in its own words.
pub async fn sign_in_to_role(
    clouds: &Clouds,
    sign_in: &RoleSignIn<'_>,
    options: AssumeRoleOptions,
) -> Result<RoleSession, RoleSignInFailure> {
    let &RoleSignIn {
        project_id,
        connection_id,
        role_arn,
        ..
    } = sign_in;
    let key = sign_in.key();
    let keeps = !options.no_cache || options.keeps_verdict;
    let now = Utc::now();
    let is_checked = sign_in.own_key.is_none();
    let kept = if options.no_cache || !is_checked {
        None
    } else {
        clouds.aws_role_checks.verdict(&key).await
    };
    let may_reuse =
        !options.no_cache && (!is_checked || kept == Some(AwsRoleCheckVerdict::RequiresExternalId));
    if may_reuse {
        if let Some(keys) = clouds
            .aws_sessions
            .lock()
            .get(&key)
            .and_then(|(keys, until)| {
                (*until - ChronoDuration::seconds(SESSION_REUSE_MARGIN_SECONDS) > now)
                    .then(|| keys.clone())
            })
        {
            return Ok(RoleSession { keys, issued: None });
        }
    }
    let signer = match sign_in.own_key {
        Some(own) => own.clone(),
        None => clouds
            .aws_server_keys(sign_in.region)
            .await
            .map_err(RoleSignInFailure::NoServerIdentity)?,
    };
    let session_name = role_session_name(connection_id);
    if kept == Some(AwsRoleCheckVerdict::TakesAnyExternalId) {
        clouds.aws_sessions.lock().remove(&key);
        return Err(RoleSignInFailure::TakesAnyExternalId);
    }
    // When this sign-in checked the role itself: a pass from then on, once it works.
    let mut checked_at_ms = None;
    if is_checked && kept.is_none() {
        let started_ms = Utc::now().timestamp_millis();
        let probe_id = format!("oneuptime-{}", hex::encode(rand::random::<[u8; 16]>()));
        let probe = request_role_session(
            clouds,
            sign_in,
            &signer,
            &[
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
            // A proxy's page, or a part of an answer.
            Ok(answer) if read_tag(&answer, "AccessKeyId").is_empty() => {
                let unread = CloudError::not_now("its answer held no session and no error");
                return Err(RoleSignInFailure::Check(unread));
            }
            Ok(_) => {
                tracing::warn!(
                    "AWS role {role_arn} (project {project_id}, connection {connection_id}) let this OneUptime sign in with an external id no project has, so it is not used: its trust policy needs the sts:ExternalId condition. The session AWS handed out was dropped unread."
                );
                if keeps {
                    let verdict = AwsRoleCheckVerdict::TakesAnyExternalId;
                    clouds.aws_role_checks.keep(&key, verdict, started_ms).await;
                    clouds.aws_sessions.lock().remove(&key);
                }
                return Err(RoleSignInFailure::TakesAnyExternalId);
            }
            Err(error) if error_code(&error.body) == TRUST_REFUSAL_CODE => {
                checked_at_ms = Some(started_ms);
            }
            Err(error) => return Err(RoleSignInFailure::Check(error)),
        }
    }
    let issued_at = Utc::now();
    let text = request_role_session(
        clouds,
        sign_in,
        &signer,
        &[
            ("Action", "AssumeRole".to_string()),
            ("Version", STS_VERSION.to_string()),
            ("RoleArn", role_arn.to_string()),
            ("RoleSessionName", session_name),
            ("ExternalId", external_id_for_project(project_id)),
            ("DurationSeconds", ROLE_SESSION_SECONDS.to_string()),
        ],
        "role sign-in",
    )
    .await
    .map_err(RoleSignInFailure::SignIn)?;
    let access_key_id = read_tag(&text, "AccessKeyId");
    let secret_access_key = read_tag(&text, "SecretAccessKey");
    let session_token = read_tag(&text, "SessionToken");
    if access_key_id.is_empty() || secret_access_key.is_empty() || session_token.is_empty() {
        return Err(RoleSignInFailure::NoSession);
    }
    if let Some(checked_at_ms) = checked_at_ms.filter(|_| keeps) {
        let verdict = AwsRoleCheckVerdict::RequiresExternalId;
        clouds
            .aws_role_checks
            .keep(&key, verdict, checked_at_ms)
            .await;
    }
    let until = DateTime::parse_from_rfc3339(&read_tag(&text, "Expiration"))
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_else(|_| issued_at + ChronoDuration::seconds(ROLE_SESSION_SECONDS));
    let keys = AwsKeys {
        access_key_id,
        secret_access_key,
        session_token: Some(session_token),
    };
    if !options.no_cache {
        let mut sessions = clouds.aws_sessions.lock();
        sessions.retain(|_, (_, until)| *until > now);
        sessions.insert(key, (keys.clone(), until));
    }
    Ok(RoleSession {
        keys,
        issued: Some((issued_at, until)),
    })
}

/// Forgets the kept session `refused` of a role, which AWS does not take any more: somebody
/// revoked it, or made the role again. One signed in to since stays.
pub fn forget_role_session(clouds: &Clouds, sign_in: &RoleSignIn<'_>, refused: &AwsKeys) {
    let key = sign_in.key();
    let mut sessions = clouds.aws_sessions.lock();
    if sessions
        .get(&key)
        .is_some_and(|(kept, _)| kept.access_key_id == refused.access_key_id)
    {
        sessions.remove(&key);
    }
}

/// Signs in to a cloud connection's role ([`sign_in_to_role`]), and says why it could not in Cloud
/// Connect's words. A new session is remembered as OneUptime's own, so that its calls are
/// recognized in CloudTrail.
async fn assume_role_with_options(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    role_arn: &str,
    options: AssumeRoleOptions,
) -> Result<AwsKeys, CloudError> {
    let project_id = settings.project_id.to_string();
    let connection_id = settings.connection_id.to_string();
    let sign_in = RoleSignIn {
        project_id: &project_id,
        connection_id: &connection_id,
        role_arn,
        region: sts_region(settings),
        own_key: None,
    };
    let session = sign_in_to_role(clouds, &sign_in, options)
        .await
        .map_err(|failure| match failure {
            RoleSignInFailure::NoServerIdentity(reason) => {
                tracing::warn!(
                    "Cloud savings: this OneUptime could not sign in to a customer's AWS role: it has no Cloud Connect access key (CLOUD_CONNECT_AWS_ACCESS_KEY_ID), and its own AWS credentials did not work. {reason}"
                );
                CloudError::settings(words::NO_SERVER_IDENTITY)
            }
            RoleSignInFailure::TakesAnyExternalId => {
                CloudError::settings(role_without_external_id_message(&project_id))
            }
            RoleSignInFailure::Check(error) => describe_role_failure(error, true),
            RoleSignInFailure::SignIn(error) => describe_role_failure(error, false),
            RoleSignInFailure::NoSession => CloudError {
                message: words::NO_CREDENTIALS_RETURNED.to_string(),
                kind: FailureKind::Other,
                status: None,
                body: String::new(),
            },
        })?;
    if let Some((issued_at, until)) = session.issued.filter(|_| !settings.connection_id.is_nil()) {
        if let Some(cache) = clouds.cache.as_deref() {
            remember_aws_session(
                cache,
                RememberAwsSession {
                    project_id: &project_id,
                    connection_id: &connection_id,
                    role_arn,
                    purpose: AwsRolePurpose::CloudConnect,
                    access_key_id: &session.keys.access_key_id,
                    issued_at_ms: issued_at.timestamp_millis(),
                    expires_at_ms: until.timestamp_millis(),
                },
                Utc::now(),
            )
            .await;
        }
    }
    Ok(session.keys)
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

#[cfg(test)]
mod s3_and_rest_coverage_tests {
    use super::*;
    use axum::extract::Path;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn read_s3_rest_and_send_rest_cover_streaming_truncation_5xx_retry_and_errortype(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/{*rest}",
            any(|method: axum::http::Method, Path(rest): Path<String>, body: String| async move {
                let mut h = HeaderMap::new();
                if method == axum::http::Method::POST {
                    let expected_ext = external_id_for_project(&uuid::Uuid::nil().to_string());
                    if !body.contains(&expected_ext) {
                        return (
                            StatusCode::FORBIDDEN,
                            h,
                            "<ErrorResponse><Error><Code>AccessDenied</Code><Message>ExternalId required</Message></Error></ErrorResponse>".to_string(),
                        );
                    }
                    return (
                        StatusCode::OK,
                        h,
                        "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAOK</AccessKeyId><SecretAccessKey>SECRETOK</SecretAccessKey><SessionToken>TOKOK</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
                    );
                }
                if rest.contains("big-obj") {
                    return (StatusCode::OK, h, "abcdefghij0123456789".to_string());
                }
                if rest.contains("throttle") {
                    if let Ok(v) = "ThrottlingException: slow".parse() {
                        h.insert("x-amzn-errortype", v);
                    }
                    return (StatusCode::TOO_MANY_REQUESTS, h, "slow down".to_string());
                }
                if rest.contains("s3-503") {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        h,
                        "<Error><Code>ServiceUnavailable</Code><Message>busy</Message></Error>"
                            .to_string(),
                    );
                }
                (StatusCode::OK, h, "ok".to_string())
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".into(),
            secret_access_key: "SECRETEXAMPLE".into(),
            session_token: None,
        };
        let mut clouds = Clouds::local(&base, keys.clone())?;
        clouds.attempts = 2;
        let settings = ConnectionSettings {
            project_id: uuid::Uuid::nil(),
            connection_id: uuid::Uuid::nil(),
            provider: "aws".into(),
            config: serde_json::Map::from_iter([(
                "roleArn".into(),
                json!("arn:aws:iam::111111111111:role/OneUptimeReadOnly"),
            )]),
            secrets: serde_json::Map::new(),
        };

        // 1. read_s3_rest truncates response cleanly at max_body_bytes + handles query params
        let bytes = read_s3_rest(
            &clouds,
            &settings,
            "",
            "111111111111",
            "/bucket/big-obj",
            &[("list-type", "2")],
            6,
            "read s3 object",
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(bytes, b"abcdef");

        // 2. read_s3_rest retries on 503 and returns classified error
        let s3_err = read_s3_rest(
            &clouds,
            &settings,
            "us-west-2",
            "111111111111",
            "/bucket/s3-503",
            &[],
            1024,
            "read s3 503",
        )
        .await;
        assert!(s3_err.is_err());

        // 3. send_aws_rest with x-amzn-errortype header + plain-text body on 429 retry
        let rest_err = send_aws_rest(
            &clouds,
            &keys,
            "s3",
            "us-east-1",
            None,
            reqwest::Method::GET,
            "/bucket/throttle",
            &[],
            &[],
            b"",
            "rest throttle",
            Some(8),
            true,
        )
        .await;
        assert!(rest_err.is_err());

        // 4. send_aws_rest with max_body_bytes truncation
        let rest_ok = send_aws_rest(
            &clouds,
            &keys,
            "s3",
            "us-east-1",
            None,
            reqwest::Method::GET,
            "/bucket/big-obj",
            &[],
            &[],
            b"",
            "rest big",
            Some(5),
            true,
        )
        .await
        .map_err(|e| e.message)?;
        assert_eq!(rest_ok.bytes, b"abcde");

        srv.abort();
        Ok(())
    }
}
