//! AWS STS (`AssumeRole`, `GetCallerIdentity`) client for Amazon SES IAM role authentication
//! (`#14452` Finding 3, `#7378`, `#10405`), implementing Node's `AwsServerIdentity`, `AwsSts`,
//! and `AmazonSesProjectRole` defenses:
//!
//! 1. Resolves OneUptime's cross-account signing identity from `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` /
//!    `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY` first, falling back to [`AwsDefaultCredentialChain`].
//! 2. Formats the trusted principal ARN as `arn:<partition>:iam::<account>:root`.
//! 3. Refuses to assume any role in OneUptime's own AWS account, failing closed when the server
//!    account cannot be confirmed via `sts:GetCallerIdentity`.
//! 4. Probes every customer role with a random `oneuptime-<32 hex>` ExternalId, `DurationSeconds=900`,
//!    and a deny-all session policy before assuming it (`#10405` confused-deputy defense), dropping
//!    any accidentally issued probe session unread and caching verdicts (24h pass / 1h refusal)
//!    locally and in the shared cache under `"cloud-aws-role-check"`.
//! 5. Redacts all raw AWS STS errors to OneUptime's `AmazonSesRoleWords` sentences so OneUptime's
//!    internal IAM principal ARN is never leaked to callers.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_http_kit::trusting_process_roots;
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use rand::RngCore;
use reqwest::{redirect, Client};

use crate::aws_credentials::{
    AwsChainCredentials, AwsCredentialChainError, AwsDefaultCredentialChain,
};
#[cfg(any(test, feature = "testkit"))]
use crate::aws_credentials::{
    AwsChainOptions, AwsEnvironment, AWS_ACCESS_KEY_ID_ENV, AWS_SECRET_ACCESS_KEY_ENV,
    AWS_SESSION_TOKEN_ENV,
};
use crate::aws_role_checks::{AwsRoleCheckVerdict, AwsRoleChecks};
use crate::aws_sign_in::{takes_credentials_no_more, NOT_PERMITTED};
use crate::email_providers::{encode_uri_component, sign_aws_request, AwsSignInput};
use crate::router::user_routes::aws_ses_external_id_for_project;

const CREDENTIAL_REFRESH_BUFFER_SECS: i64 = 300;
const ASSUMED_ROLE_SESSION_SECONDS: u32 = 3600;
const ROLE_CHECK_SESSION_SECONDS: u32 = 900;
const ROLE_CHECK_SESSION_POLICY: &str =
    r#"{"Version":"2012-10-17","Statement":[{"Effect":"Deny","Action":"*","Resource":"*"}]}"#;
const AMAZON_SES_KEY_PREFIX: &str = "amazon-ses|";
const TRUST_REFUSAL_CODE: &str = "AccessDenied";
const IDENTITY_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
const IDENTITY_FAILURE_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_CACHE_ENTRIES: usize = 10_000;

/// Environment variable holding the Cloud Connect AWS access key ID (`AwsServerIdentity`).
pub const CLOUD_CONNECT_AWS_ACCESS_KEY_ID_ENV: &str = "CLOUD_CONNECT_AWS_ACCESS_KEY_ID";
/// Environment variable holding the Cloud Connect AWS secret access key (`AwsServerIdentity`).
pub const CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY_ENV: &str = "CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY";

// Exact sentences from Node's `Common/Types/Email/AmazonSesRoleWords.ts`.
pub const AMAZON_SES_ROLE_CHECK_RATE_LIMITED: &str = "AWS asked OneUptime to slow down while it checked that this config's IAM role requires its external ID, so the email was not sent. OneUptime checks again for the next email.";
pub const AMAZON_SES_ROLE_SIGN_IN_RATE_LIMITED: &str = "AWS asked OneUptime to slow down while it signed in to this config's IAM role, so the email was not sent. OneUptime signs in again for the next email.";
pub const AMAZON_SES_ROLE_CHECK_UNANSWERED: &str = "AWS did not answer while OneUptime checked that this config's IAM role requires its external ID, so the email was not sent. OneUptime checks again for the next email.";
pub const AMAZON_SES_ROLE_SIGN_IN_UNANSWERED: &str = "AWS did not answer while OneUptime signed in to this config's IAM role, so the email was not sent. OneUptime signs in again for the next email.";
pub const AMAZON_SES_ROLE_SERVER_CREDENTIALS_REFUSED: &str = "AWS did not take the credentials this OneUptime signs in to roles with, so the email was not sent. That is not the role's setup: OneUptime tries again for the next email, and the server's log says why.";
pub const AMAZON_SES_ROLE_CHECK_FAILED: &str = "OneUptime could not check that this config's IAM role requires its external ID, so it does not send through it. Check that the Role ARN is right, then send a test email.";
pub const AMAZON_SES_ROLE_SIGN_IN_NOT_PERMITTED: &str = "OneUptime could not sign in to this config's IAM role. Check that the role exists and that its trust policy is the one this config shows, with its external ID.";
pub const AMAZON_SES_ROLE_SIGN_IN_REFUSED: &str = "AWS did not let OneUptime sign in to this config's IAM role. Check that the Role ARN is right and that the role's trust policy is the one this config shows, with its external ID.";
pub const AMAZON_SES_ROLE_NO_CREDENTIALS_RETURNED: &str =
    "AWS did not return credentials for this config's IAM role, so the email was not sent.";
pub const AMAZON_SES_ROLE_SERVER_CREDENTIALS_UNAVAILABLE: &str = "This OneUptime could not get its own AWS credentials just now, so the email was not sent. It tries again for the next email.";
pub const AMAZON_SES_ROLE_NO_SERVER_IDENTITY: &str = "This OneUptime has no AWS identity to sign in to a role with, so it cannot send through this config's IAM role. Sign in to Amazon SES with an access key instead.";
pub const AMAZON_SES_ROLE_WITHOUT_EXTERNAL_ID: &str = "This role lets OneUptime sign in without this config's external ID, so any project that knows its ARN could send email through your AWS account. OneUptime does not send through it until you add the sts:ExternalId condition of this config's trust policy to the role.";
pub const AMAZON_SES_ROLE_IN_SERVER_ACCOUNT: &str = "This role is in this OneUptime's own AWS account, which OneUptime never sends a project's email through. Create the role in your own AWS account.";
pub const AMAZON_SES_SERVER_ACCOUNT_UNKNOWN: &str = "OneUptime could not tell which AWS account it signs in from, so it does not sign in to this config's IAM role. It tries again for the next email.";
pub const AMAZON_SES_ROLE_CONFIG_INCOMPLETE: &str =
    "Amazon SES needs a Role ARN and a Region to sign in with an IAM role.";
pub const AMAZON_SES_ROLE_ARN_INVALID: &str = "Enter the ARN of an IAM role in your AWS account, such as arn:aws:iam::123456789012:role/OneUptimeSes.";

const AWS_AUTH_ERROR_CODES: [&str; 12] = [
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

const AWS_THROTTLING_ERROR_CODES: [&str; 14] = [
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

const AWS_TRANSIENT_ERROR_CODES: [&str; 9] = [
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

/// Temporary or static AWS credentials used to sign SES or STS requests.
#[derive(Clone, PartialEq, Eq)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl From<AwsChainCredentials> for AwsCredentials {
    fn from(found: AwsChainCredentials) -> Self {
        Self {
            access_key_id: found.access_key_id,
            secret_access_key: found.secret_access_key,
            session_token: found.session_token,
            expires_at: found.expires_at,
        }
    }
}

impl std::fmt::Debug for AwsCredentials {
    /// Which they are, and nothing that a request could be signed with.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsCredentials")
            .field("access_key_id", &self.access_key_id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl AwsCredentials {
    /// Whether these credentials are still valid with at least 5 minutes of headroom.
    pub fn is_fresh(&self, now: DateTime<Utc>) -> bool {
        match self.expires_at {
            None => true,
            Some(exp) => exp - now > ChronoDuration::seconds(CREDENTIAL_REFRESH_BUFFER_SECS),
        }
    }
}

/// Caller identity returned by `sts:GetCallerIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsCallerIdentity {
    pub account: String,
    pub arn: String,
}

impl AwsCallerIdentity {
    /// Formats the account root ARN that customer IAM roles trust (`arn:<partition>:iam::<account>:root`).
    pub fn trusted_principal_arn(&self) -> String {
        trusted_principal_arn_for_caller(self)
    }
}

/// Formats `arn:<partition>:iam::<account>:root` matching Node's `AwsServerIdentity.getTrustedPrincipalArn`.
pub fn trusted_principal_arn_for_caller(identity: &AwsCallerIdentity) -> String {
    let partition = if identity.arn.starts_with("arn:aws-us-gov:") {
        "aws-us-gov"
    } else if identity.arn.starts_with("arn:aws-cn:") {
        "aws-cn"
    } else {
        "aws"
    };
    format!("arn:{partition}:iam::{}:root", identity.account)
}

/// Normalizes any AWS IAM/STS caller ARN into `arn:<partition>:iam::<account>:root`.
/// Returns the input trimmed unchanged if it is not a recognized 6-segment AWS ARN with a 12-digit account.
pub fn normalize_trusted_principal_arn(raw: &str) -> String {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.splitn(6, ':').collect();
    if parts.len() == 6
        && parts[0] == "arn"
        && matches!(parts[1], "aws" | "aws-cn" | "aws-us-gov")
        && parts[4].len() == 12
        && parts[4].bytes().all(|b| b.is_ascii_digit())
    {
        return format!("arn:{}:iam::{}:root", parts[1], parts[4]);
    }
    trimmed.to_owned()
}

/// Validates an AWS IAM role ARN (`arn:aws(-cn|-us-gov)?:iam::<12 digits>:role/<name>`),
/// matching Node's `Common/Types/Cloud/AwsRoleArn.ts`.
pub fn is_valid_aws_iam_role_arn(raw: &str) -> bool {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 6 {
        return false;
    }
    let [arn, partition, service, region, account, resource] =
        [parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]];
    if arn != "arn"
        || !matches!(partition, "aws" | "aws-cn" | "aws-us-gov")
        || service != "iam"
        || !region.is_empty()
        || account.len() != 12
        || !account.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Some(name_and_path) = resource.strip_prefix("role/") else {
        return false;
    };
    if name_and_path.is_empty() || resource.len() > 517 || resource.ends_with('/') {
        return false;
    }
    name_and_path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"+=,.@_-/".contains(&b))
}

/// Extracts the 12-digit AWS account ID from a valid IAM role ARN.
pub fn aws_role_arn_account(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if !is_valid_aws_iam_role_arn(trimmed) {
        return None;
    }
    trimmed.split(':').nth(4)
}

/// Computes the STS partition home region (`us-east-1`, `us-gov-west-1`, `cn-north-1`).
pub fn sts_home_region(region: &str) -> &'static str {
    let clean = region.trim().to_ascii_lowercase();
    if clean.starts_with("cn-") {
        "cn-north-1"
    } else if clean.starts_with("us-gov-") {
        "us-gov-west-1"
    } else {
        "us-east-1"
    }
}

/// Computes the STS endpoint host for `region`.
pub fn aws_sts_host(region: &str) -> String {
    let clean = region.trim().to_ascii_lowercase();
    if clean.is_empty() {
        return "sts.amazonaws.com".to_owned();
    }
    let suffix = if clean.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("sts.{clean}.{suffix}")
}

/// Builds the CloudTrail `RoleSessionName` (`OneUptime-<alnum>`, capped at 64 chars).
pub fn role_session_name_for(connection_id: &str) -> String {
    let source = if connection_id.trim().is_empty() {
        "test"
    } else {
        connection_id
    };
    let clean: String = source
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let mut name = format!("OneUptime-{clean}");
    name.truncate(64);
    name
}

/// Parameters for assuming a project's Amazon SES IAM role.
#[derive(Debug, Clone)]
pub struct AmazonSesRoleAssumeInput<'a> {
    pub project_id: &'a str,
    pub config_id: &'a str,
    pub role_arn: &'a str,
    pub region: &'a str,
    pub checks_afresh: bool,
}

/// Why there are no credentials to sign a request to AWS with. It names nothing of the server's
/// own AWS account.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct AwsSignInError {
    pub message: String,
    pub is_retryable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoleIdentitySource {
    CloudConnectKey,
    Chain,
}

#[derive(Debug, Clone)]
struct CachedCallerIdentity {
    fingerprint: String,
    identity: Option<AwsCallerIdentity>,
    cached_at: Instant,
    valid_for: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StsFailureKind {
    RateLimited,
    Unavailable,
    Authentication,
    Permission,
    Other,
}

#[derive(Debug, Clone)]
struct StsRequestError {
    kind: StsFailureKind,
    code: String,
    raw_detail: String,
}

/// Extracts `<tag>value</tag>` from an AWS STS XML response (with basic XML entity decoding).
fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let raw = xml[start..end].trim();
    if raw.is_empty() {
        return None;
    }
    Some(
        raw.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

fn parse_sts_credentials_xml(
    xml: &str,
    require_session_token: bool,
) -> Result<AwsCredentials, String> {
    let access_key_id = extract_xml_tag(xml, "AccessKeyId")
        .ok_or_else(|| "AWS STS response missing AccessKeyId".to_owned())?;
    let secret_access_key = extract_xml_tag(xml, "SecretAccessKey")
        .ok_or_else(|| "AWS STS response missing SecretAccessKey".to_owned())?;
    let session_token = extract_xml_tag(xml, "SessionToken");
    if require_session_token && session_token.is_none() {
        return Err("AWS STS response missing SessionToken".to_owned());
    }
    let expires_at = extract_xml_tag(xml, "Expiration")
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|| {
            Some(Utc::now() + ChronoDuration::seconds(i64::from(ASSUMED_ROLE_SESSION_SECONDS)))
        });
    Ok(AwsCredentials {
        access_key_id,
        secret_access_key,
        session_token,
        expires_at,
    })
}

fn classify_sts_http_error(status: u16, xml: &str) -> StsRequestError {
    let code = extract_xml_tag(xml, "Code").unwrap_or_default();
    let message = extract_xml_tag(xml, "Message").unwrap_or_default();
    let raw_detail = match (code.is_empty(), message.is_empty()) {
        (false, false) => format!("HTTP {status} {code}: {message}"),
        (false, true) => format!("HTTP {status} {code}"),
        (true, false) => format!("HTTP {status}: {message}"),
        (true, true) => format!("HTTP {status}"),
    };
    let kind = if status == 429 || AWS_THROTTLING_ERROR_CODES.contains(&code.as_str()) {
        StsFailureKind::RateLimited
    } else if matches!(status, 500 | 502 | 503 | 504)
        || AWS_TRANSIENT_ERROR_CODES.contains(&code.as_str())
    {
        StsFailureKind::Unavailable
    } else if AWS_AUTH_ERROR_CODES.contains(&code.as_str()) {
        StsFailureKind::Authentication
    } else if NOT_PERMITTED.contains(&code.as_str()) {
        StsFailureKind::Permission
    } else {
        StsFailureKind::Other
    };
    StsRequestError {
        kind,
        code,
        raw_detail,
    }
}

fn describe_amazon_ses_role_failure(
    err: &StsRequestError,
    role_arn: &str,
    is_check: bool,
) -> AwsSignInError {
    let (message, is_retryable) = match err.kind {
        StsFailureKind::RateLimited => (
            if is_check {
                AMAZON_SES_ROLE_CHECK_RATE_LIMITED
            } else {
                AMAZON_SES_ROLE_SIGN_IN_RATE_LIMITED
            },
            true,
        ),
        StsFailureKind::Unavailable => (
            if is_check {
                AMAZON_SES_ROLE_CHECK_UNANSWERED
            } else {
                AMAZON_SES_ROLE_SIGN_IN_UNANSWERED
            },
            true,
        ),
        StsFailureKind::Authentication => (AMAZON_SES_ROLE_SERVER_CREDENTIALS_REFUSED, true),
        StsFailureKind::Permission => (
            if is_check {
                AMAZON_SES_ROLE_CHECK_FAILED
            } else {
                AMAZON_SES_ROLE_SIGN_IN_NOT_PERMITTED
            },
            false,
        ),
        StsFailureKind::Other => (
            if is_check {
                AMAZON_SES_ROLE_CHECK_FAILED
            } else {
                AMAZON_SES_ROLE_SIGN_IN_REFUSED
            },
            false,
        ),
    };

    if !is_check && err.code == TRUST_REFUSAL_CODE {
        tracing::debug!(
            role_arn,
            raw_error = %err.raw_detail,
            "Amazon SES: could not sign in to customer IAM role"
        );
    } else if is_check {
        tracing::warn!(
            role_arn,
            raw_error = %err.raw_detail,
            "Amazon SES: could not check that role requires its project's external id, so it was not signed in to"
        );
    } else {
        tracing::warn!(
            role_arn,
            raw_error = %err.raw_detail,
            "Amazon SES: could not sign in to customer IAM role"
        );
    }

    AwsSignInError {
        message: message.to_owned(),
        is_retryable,
    }
}

fn random_role_check_external_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!("oneuptime-{}", hex::encode(bytes))
}

/// Pure-Rust AWS credentials resolver and STS client with in-memory + optional shared
/// role-check verdict caching.
#[derive(Clone)]
pub struct AwsStsClient {
    http: Client,
    /// Optional STS endpoint override (e.g. `http://127.0.0.1:PORT` for tests).
    pub sts_origin_override: Option<String>,
    /// Where the server's own credentials come from: the process's one chain, by default.
    pub chain: Arc<AwsDefaultCredentialChain>,
    assumed_cache: Arc<Mutex<HashMap<String, AwsCredentials>>>,
    server_identity_cache: Arc<Mutex<Option<CachedCallerIdentity>>>,
    role_checks: AwsRoleChecks,
}

impl std::fmt::Debug for AwsStsClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsStsClient")
            .field("sts_origin_override", &self.sts_origin_override)
            .field("role_checks", &self.role_checks)
            .finish_non_exhaustive()
    }
}

impl Default for AwsStsClient {
    fn default() -> Self {
        let http = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            http,
            sts_origin_override: None,
            chain: AwsDefaultCredentialChain::shared(),
            assumed_cache: Arc::new(Mutex::new(HashMap::new())),
            server_identity_cache: Arc::new(Mutex::new(None)),
            role_checks: AwsRoleChecks::default(),
        }
    }
}

impl AwsStsClient {
    /// In a test: asks STS at `sts_origin`, as a server with the credentials `own` in its
    /// environment.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_override(sts_origin: impl Into<String>, own: AwsCredentials) -> Self {
        let variables = [
            (AWS_ACCESS_KEY_ID_ENV, Some(own.access_key_id)),
            (AWS_SECRET_ACCESS_KEY_ENV, Some(own.secret_access_key)),
            (AWS_SESSION_TOKEN_ENV, own.session_token),
        ];
        let environment = variables
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_owned(), value?)))
            .collect();
        let options = AwsChainOptions {
            env: AwsEnvironment::Given(environment),
            ..AwsChainOptions::default()
        };
        Self {
            sts_origin_override: Some(sts_origin.into()),
            chain: Arc::new(AwsDefaultCredentialChain::new(options)),
            ..Self::default()
        }
    }

    /// Attaches a shared [`CacheBackend`] so `#10405` ExternalId probe verdicts are shared across
    /// servers under `"cloud-aws-role-check"` (matching Node's `AwsRoleCheckCache`).
    pub fn set_role_check_cache(&mut self, cache: Arc<dyn CacheBackend>) {
        self.role_checks = self.role_checks.clone().with_cache(cache);
    }

    fn sts_endpoint(&self, region: &str) -> (String, String) {
        if let Some(override_origin) = self
            .sts_origin_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let trimmed = override_origin.trim_end_matches('/');
            let host = reqwest::Url::parse(trimmed)
                .ok()
                .and_then(|u| {
                    u.host_str().map(|h| match u.port() {
                        Some(p) => format!("{h}:{p}"),
                        None => h.to_owned(),
                    })
                })
                .unwrap_or_else(|| aws_sts_host(region));
            return (format!("{trimmed}/"), host);
        }
        let host = aws_sts_host(region);
        (format!("https://{host}/"), host)
    }

    /// Reads configured `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` & `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`.
    fn configured_cloud_connect_key(&self) -> Option<AwsCredentials> {
        let access_key_id = self.chain.read_env(CLOUD_CONNECT_AWS_ACCESS_KEY_ID_ENV);
        let secret_access_key = self.chain.read_env(CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY_ENV);
        if access_key_id.is_empty() || secret_access_key.is_empty() {
            return None;
        }
        Some(AwsCredentials {
            access_key_id,
            secret_access_key,
            session_token: None,
            expires_at: None,
        })
    }

    /// Whether this server has an AWS identity source configured for cross-account role assumption
    /// (`AwsServerIdentity.isConfigured`).
    pub fn is_role_identity_configured(&self) -> bool {
        self.configured_cloud_connect_key().is_some() || self.chain.source().is_some()
    }

    fn identity_cache_fingerprint(&self) -> String {
        if let Some(key) = self.configured_cloud_connect_key() {
            return format!("cloud-connect:{}", key.access_key_id);
        }
        format!("chain:{}", self.chain.region().unwrap_or_default())
    }

    fn server_sts_home_region(&self) -> &'static str {
        let region = self
            .chain
            .region()
            .unwrap_or_else(|| "us-east-1".to_owned());
        sts_home_region(&region)
    }

    fn identity_sts_region(&self, source: RoleIdentitySource) -> &'static str {
        match source {
            RoleIdentitySource::CloudConnectKey => "us-east-1",
            RoleIdentitySource::Chain => self.server_sts_home_region(),
        }
    }

    /// Forgets the credentials in `base` when STS refused them with `code`. Whether the next
    /// request is signed with others.
    fn forget_if_refused(
        &self,
        base: &AwsCredentials,
        source: RoleIdentitySource,
        code: &str,
    ) -> bool {
        source == RoleIdentitySource::Chain && self.refused(&base.access_key_id, code)
    }

    /// Resolves OneUptime's cross-account role-assumption credentials (`AwsServerIdentity.getCredentials`):
    /// `CLOUD_CONNECT_AWS_*` -> `AwsDefaultCredentialChain`.
    async fn resolve_role_identity_credentials(
        &self,
    ) -> Result<(AwsCredentials, RoleIdentitySource), AwsCredentialChainError> {
        if let Some(creds) = self.configured_cloud_connect_key() {
            return Ok((creds, RoleIdentitySource::CloudConnectKey));
        }
        let region_hint = self.server_sts_home_region();
        let found = self.chain.credentials(Some(region_hint)).await?;
        Ok((found.into(), RoleIdentitySource::Chain))
    }

    /// The server's own AWS credentials, from the first source the environment sets up, in the
    /// AWS SDKs' order ([`AwsDefaultCredentialChain`]); or why there are none, in words that say
    /// what to change. `region` is where the request goes: STS is asked there for a web identity
    /// when the server does not say which Region it runs in.
    pub async fn resolve_server_credentials(&self, region: &str) -> Result<AwsCredentials, String> {
        let found = self.chain.credentials(Some(region)).await;
        found.map(Into::into).map_err(|error| error.message)
    }

    /// AWS refused a request, with `code`, that was signed with the server's own credentials of
    /// `access_key_id`. Ones that it does not know, or that expired, are forgotten. Whether the
    /// next request is signed with others.
    pub fn refused(&self, access_key_id: &str, code: &str) -> bool {
        takes_credentials_no_more(code) && self.forget_server_credentials(access_key_id)
    }

    /// Forgets the server's own credentials of `access_key_id`, which AWS does not take any more.
    /// Whether there can be others.
    pub(crate) fn forget_server_credentials(&self, access_key_id: &str) -> bool {
        self.chain.forget(access_key_id)
    }

    async fn send_sts_form(
        &self,
        base: &AwsCredentials,
        signing_region: &str,
        form_body: String,
    ) -> Result<String, StsRequestError> {
        let (url, host) = self.sts_endpoint(signing_region);
        let content_type = "application/x-www-form-urlencoded; charset=utf-8";
        let headers = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: &host,
            path: "/",
            query: &[],
            headers: &[("Content-Type", content_type)],
            body: form_body.as_bytes(),
            access_key_id: &base.access_key_id,
            secret_access_key: &base.secret_access_key,
            session_token: base.session_token.as_deref(),
            region: signing_region,
            service: "sts",
            now: Utc::now(),
        });

        let mut req = self.http.post(&url).body(form_body);
        for (name, value) in headers {
            req = req.header(name, value);
        }
        let resp = req.send().outside().await.map_err(|e| StsRequestError {
            kind: StsFailureKind::Unavailable,
            code: String::new(),
            raw_detail: format!("transport error: {e}"),
        })?;
        let status = resp.status().as_u16();
        let xml = resp.text().await.map_err(|e| StsRequestError {
            kind: StsFailureKind::Unavailable,
            code: String::new(),
            raw_detail: format!("HTTP {status}, and its body could not be read: {e}"),
        })?;
        if !(200..300).contains(&status) {
            return Err(classify_sts_http_error(status, &xml));
        }
        Ok(xml)
    }

    /// Resolves OneUptime's own AWS caller identity (`account` + `arn`) for cross-account IAM role
    /// assumption (`AwsServerIdentity.getIdentity`), caching hits for 1h and failures for 5m.
    pub async fn get_server_caller_identity(&self) -> Option<AwsCallerIdentity> {
        let fingerprint = self.identity_cache_fingerprint();
        if let Some(cached) = self.server_identity_cache.lock().clone() {
            if cached.fingerprint == fingerprint && cached.cached_at.elapsed() < cached.valid_for {
                return cached.identity;
            }
        }

        let remember = |identity: Option<AwsCallerIdentity>| {
            let valid_for = if identity.is_some() {
                IDENTITY_CACHE_TTL
            } else {
                IDENTITY_FAILURE_CACHE_TTL
            };
            *self.server_identity_cache.lock() = Some(CachedCallerIdentity {
                fingerprint: fingerprint.clone(),
                identity: identity.clone(),
                cached_at: Instant::now(),
                valid_for,
            });
            identity
        };

        let (creds, source) = match self.resolve_role_identity_credentials().await {
            Ok(pair) => pair,
            Err(err) => {
                tracing::debug!(
                    error = %err.message,
                    "Amazon SES: server has no AWS identity for IAM role assumption"
                );
                return remember(None);
            }
        };

        let region = self.identity_sts_region(source);
        match self
            .send_sts_form(
                &creds,
                region,
                "Action=GetCallerIdentity&Version=2011-06-15".to_owned(),
            )
            .await
        {
            Ok(xml) => {
                let account = extract_xml_tag(&xml, "Account").unwrap_or_default();
                let arn = extract_xml_tag(&xml, "Arn").unwrap_or_default();
                if account.len() == 12 && account.bytes().all(|b| b.is_ascii_digit()) {
                    remember(Some(AwsCallerIdentity { account, arn }))
                } else {
                    tracing::warn!(
                        "Amazon SES: AWS GetCallerIdentity did not return a 12-digit Account"
                    );
                    remember(None)
                }
            }
            Err(err) => {
                tracing::error!(
                    raw_error = %err.raw_detail,
                    "Amazon SES: AWS refused this OneUptime's own identity on GetCallerIdentity"
                );
                if self.forget_if_refused(&creds, source, &err.code) {
                    return None;
                }
                remember(None)
            }
        }
    }

    /// Returns `arn:<partition>:iam::<account>:root` for `GET /smtp-config/aws-role-setup`,
    /// or `None` when the server has no working AWS identity.
    pub async fn get_server_trusted_principal_arn(&self) -> Option<String> {
        self.get_server_caller_identity()
            .await
            .map(|id| id.trusted_principal_arn())
    }

    async fn assert_not_in_server_account(
        &self,
        role_arn: &str,
        project_id: &str,
        config_id: &str,
    ) -> Result<(), AwsSignInError> {
        let Some(identity) = self.get_server_caller_identity().await else {
            if !self.is_role_identity_configured() {
                return Err(AwsSignInError {
                    message: AMAZON_SES_ROLE_NO_SERVER_IDENTITY.to_owned(),
                    is_retryable: false,
                });
            }
            return Err(AwsSignInError {
                message: AMAZON_SES_SERVER_ACCOUNT_UNKNOWN.to_owned(),
                is_retryable: true,
            });
        };

        if aws_role_arn_account(role_arn) == Some(identity.account.as_str()) {
            tracing::warn!(
                project_id,
                config_id,
                role_arn,
                "Amazon SES: refused to assume IAM role in OneUptime's own AWS account"
            );
            return Err(AwsSignInError {
                message: AMAZON_SES_ROLE_IN_SERVER_ACCOUNT.to_owned(),
                is_retryable: false,
            });
        }
        Ok(())
    }

    /// Asks to sign in to the role with an external id that no project has. Only AWS's refusal
    /// is a pass; an answer that says nothing of the role is a failure, and is asked again for the
    /// next email.
    async fn probe_role_external_id(
        &self,
        base: &AwsCredentials,
        source: RoleIdentitySource,
        role_arn: &str,
        role_session_name: &str,
        sts_region: &str,
    ) -> Result<AwsRoleCheckVerdict, AwsSignInError> {
        let probe_ext = random_role_check_external_id();
        let form_body = format!(
            "Action=AssumeRole&Version=2011-06-15&RoleArn={}&RoleSessionName={}&ExternalId={}&DurationSeconds={}&Policy={}",
            encode_uri_component(role_arn),
            encode_uri_component(role_session_name),
            encode_uri_component(&probe_ext),
            ROLE_CHECK_SESSION_SECONDS,
            encode_uri_component(ROLE_CHECK_SESSION_POLICY),
        );
        match self.send_sts_form(base, sts_region, form_body).await {
            // A proxy's page, or a part of an answer.
            Ok(answer) if extract_xml_tag(&answer, "AccessKeyId").is_none() => {
                let unread = StsRequestError {
                    kind: StsFailureKind::Unavailable,
                    code: String::new(),
                    raw_detail: "the answer held no session and no error".to_owned(),
                };
                Err(describe_amazon_ses_role_failure(&unread, role_arn, true))
            }
            // The session is dropped: the role accepted a random ExternalId!
            Ok(_dropped) => Ok(AwsRoleCheckVerdict::TakesAnyExternalId),
            Err(err) if err.code == TRUST_REFUSAL_CODE => {
                Ok(AwsRoleCheckVerdict::RequiresExternalId)
            }
            Err(err) => {
                self.forget_if_refused(base, source, &err.code);
                Err(describe_amazon_ses_role_failure(&err, role_arn, true))
            }
        }
    }

    /// Cache key matching Node's `AmazonSesProjectRole.keyOf`.
    pub fn amazon_ses_cache_key(project_id: &str, config_id: &str, role_arn: &str) -> String {
        format!(
            "{AMAZON_SES_KEY_PREFIX}{}|{}|{}",
            project_id.trim(),
            config_id.trim(),
            role_arn.trim()
        )
    }

    /// Forgets the session of `access_key_id` in a project's role, which AWS does not take any
    /// more. One signed in to since stays.
    pub(crate) fn forget_amazon_ses_session(
        &self,
        project_id: &str,
        config_id: &str,
        role_arn: &str,
        access_key_id: &str,
    ) {
        let key = Self::amazon_ses_cache_key(project_id, config_id, role_arn);
        let mut sessions = self.assumed_cache.lock();
        if sessions
            .get(&key)
            .is_some_and(|kept| kept.access_key_id == access_key_id)
        {
            sessions.remove(&key);
        }
    }

    /// Full hardened Amazon SES project IAM role assumption matching Node's
    /// `AmazonSesProjectRole.getSession` + `AwsSts.assumeRole`:
    /// 1. Validates config inputs and role ARN.
    /// 2. Refuses any role in OneUptime's own AWS account (fail-closed).
    /// 3. Reuses a cached session only while fresh AND while its `#10405` verdict holds.
    /// 4. Probes with a random ExternalId + deny-all session policy when no valid verdict holds.
    /// 5. Assumes the role with the project's derived `amazon-ses-aws-external-id` ExternalId
    ///    and redacts all AWS STS errors.
    pub async fn assume_amazon_ses_role(
        &self,
        input: &AmazonSesRoleAssumeInput<'_>,
    ) -> Result<AwsCredentials, AwsSignInError> {
        let project_id = input.project_id.trim();
        let config_id = input.config_id.trim();
        let role_arn = input.role_arn.trim();
        let region = input.region.trim().to_ascii_lowercase();

        if project_id.is_empty() || config_id.is_empty() || region.is_empty() {
            return Err(AwsSignInError {
                message: AMAZON_SES_ROLE_CONFIG_INCOMPLETE.to_owned(),
                is_retryable: false,
            });
        }
        if !is_valid_aws_iam_role_arn(role_arn) {
            return Err(AwsSignInError {
                message: AMAZON_SES_ROLE_ARN_INVALID.to_owned(),
                is_retryable: false,
            });
        }

        // 1. Same-account refusal (fail-closed).
        self.assert_not_in_server_account(role_arn, project_id, config_id)
            .await?;

        let key = Self::amazon_ses_cache_key(project_id, config_id, role_arn);
        let now = Utc::now();

        // 2. Reuse cached session only while fresh AND its role-check verdict still passes.
        if !input.checks_afresh {
            let cached = self.assumed_cache.lock().get(&key).cloned();
            if let Some(session) = cached {
                let verdict_ok = self.role_checks.verdict(&key).await
                    == Some(AwsRoleCheckVerdict::RequiresExternalId);
                if session.is_fresh(now) && verdict_ok {
                    return Ok(session);
                }
                self.forget_amazon_ses_session(
                    project_id,
                    config_id,
                    role_arn,
                    &session.access_key_id,
                );
            }
        }

        // 3. Resolve server signing credentials (CLOUD_CONNECT_AWS_* -> default chain).
        let (base, source) = self
            .resolve_role_identity_credentials()
            .await
            .map_err(|err| {
                tracing::warn!(
                    error = %err.message,
                    "Amazon SES: server could not obtain AWS credentials to assume project IAM role"
                );
                AwsSignInError {
                    message: if err.is_retryable {
                        AMAZON_SES_ROLE_SERVER_CREDENTIALS_UNAVAILABLE.to_owned()
                    } else {
                        AMAZON_SES_ROLE_NO_SERVER_IDENTITY.to_owned()
                    },
                    is_retryable: err.is_retryable,
                }
            })?;

        let sts_region = sts_home_region(&region);
        let role_session_name = role_session_name_for(config_id);

        // 4. Confused-deputy `#10405` ExternalId probe (unless a passing verdict holds and !checks_afresh).
        let kept_verdict = if input.checks_afresh {
            None
        } else {
            self.role_checks.verdict(&key).await
        };
        if kept_verdict == Some(AwsRoleCheckVerdict::TakesAnyExternalId) {
            return Err(AwsSignInError {
                message: AMAZON_SES_ROLE_WITHOUT_EXTERNAL_ID.to_owned(),
                is_retryable: false,
            });
        }

        let mut checked_at_ms: Option<i64> = None;
        if kept_verdict != Some(AwsRoleCheckVerdict::RequiresExternalId) {
            let started_ms = Utc::now().timestamp_millis();
            checked_at_ms = Some(started_ms);
            let verdict = self
                .probe_role_external_id(&base, source, role_arn, &role_session_name, sts_region)
                .await?;
            if verdict == AwsRoleCheckVerdict::TakesAnyExternalId {
                tracing::warn!(
                    project_id,
                    config_id,
                    role_arn,
                    "Amazon SES: role allowed AssumeRole with a random ExternalId; refused and probe session dropped unread"
                );
                self.role_checks.keep(&key, verdict, started_ms).await;
                return Err(AwsSignInError {
                    message: AMAZON_SES_ROLE_WITHOUT_EXTERNAL_ID.to_owned(),
                    is_retryable: false,
                });
            }
        }

        // 5. Real STS AssumeRole with the project's derived ExternalId.
        let external_id = aws_ses_external_id_for_project(project_id);
        let form_body = format!(
            "Action=AssumeRole&Version=2011-06-15&RoleArn={}&RoleSessionName={}&ExternalId={}&DurationSeconds={}",
            encode_uri_component(role_arn),
            encode_uri_component(&role_session_name),
            encode_uri_component(&external_id),
            ASSUMED_ROLE_SESSION_SECONDS,
        );
        let xml = self
            .send_sts_form(&base, sts_region, form_body)
            .await
            .map_err(|err| {
                self.forget_if_refused(&base, source, &err.code);
                describe_amazon_ses_role_failure(&err, role_arn, false)
            })?;

        let creds = parse_sts_credentials_xml(&xml, true).map_err(|detail| {
            tracing::warn!(
                role_arn,
                detail,
                "Amazon SES: AWS STS AssumeRole returned incomplete credentials"
            );
            AwsSignInError {
                message: AMAZON_SES_ROLE_NO_CREDENTIALS_RETURNED.to_owned(),
                is_retryable: false,
            }
        })?;

        if let Some(ts) = checked_at_ms {
            self.role_checks
                .keep(&key, AwsRoleCheckVerdict::RequiresExternalId, ts)
                .await;
        }
        {
            let mut sessions = self.assumed_cache.lock();
            if sessions.len() > MAX_CACHE_ENTRIES && !sessions.contains_key(&key) {
                sessions.clear();
            }
            sessions.insert(key, creds.clone());
        }
        Ok(creds)
    }
}

#[cfg(test)]
mod aws_sts_unit_tests {
    use super::*;
    use crate::aws_credentials::AWS_EC2_METADATA_DISABLED_ENV;
    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use ou_cache::LocalCacheBackend;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[test]
    fn role_arn_validation_account_extraction_and_trusted_principal_formatting() {
        assert!(is_valid_aws_iam_role_arn(
            "arn:aws:iam::123456789012:role/OneUptimeSes"
        ));
        assert!(is_valid_aws_iam_role_arn(
            "arn:aws-us-gov:iam::123456789012:role/path/to/MyRole_+=,.@-"
        ));
        assert!(is_valid_aws_iam_role_arn(
            "arn:aws-cn:iam::123456789012:role/MailRole"
        ));
        assert!(!is_valid_aws_iam_role_arn(
            "arn:aws:iam::123456789012:role/trailing/"
        ));
        assert!(!is_valid_aws_iam_role_arn(
            "arn:aws:iam::123456789012:role/bad$char"
        ));
        assert!(!is_valid_aws_iam_role_arn("arn:aws:iam::12345:role/short"));
        assert_eq!(
            aws_role_arn_account("arn:aws:iam::222233334444:role/SesRole"),
            Some("222233334444")
        );
        assert_eq!(aws_role_arn_account("not-an-arn"), None);

        assert_eq!(
            trusted_principal_arn_for_caller(&AwsCallerIdentity {
                account: "111122223333".to_owned(),
                arn: "arn:aws:sts::111122223333:assumed-role/oneuptime-pod/sess".to_owned(),
            }),
            "arn:aws:iam::111122223333:root"
        );
        assert_eq!(
            trusted_principal_arn_for_caller(&AwsCallerIdentity {
                account: "111122223333".to_owned(),
                arn: "arn:aws-us-gov:iam::111122223333:user/cloud-connect".to_owned(),
            }),
            "arn:aws-us-gov:iam::111122223333:root"
        );
        assert_eq!(
            trusted_principal_arn_for_caller(&AwsCallerIdentity {
                account: "111122223333".to_owned(),
                arn: "arn:aws-cn:iam::111122223333:role/oneuptime".to_owned(),
            }),
            "arn:aws-cn:iam::111122223333:root"
        );
        assert_eq!(
            normalize_trusted_principal_arn("arn:aws:iam::111122223333:role/OneUptimeServer"),
            "arn:aws:iam::111122223333:root"
        );
        assert_eq!(sts_home_region("eu-west-1"), "us-east-1");
        assert_eq!(sts_home_region("us-gov-east-1"), "us-gov-west-1");
        assert_eq!(sts_home_region("cn-northwest-1"), "cn-north-1");
        assert_eq!(role_session_name_for("cfg-12_34!"), "OneUptime-cfg1234");
    }

    #[tokio::test]
    async fn a4_t5_03_enforces_same_account_refusal_probe_redaction_and_cloud_connect_identity(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project_id = "proj-a4-t5-03";
        let config_id = "cfg-a4-t5-03";
        let expected_ext = aws_ses_external_id_for_project(project_id);
        let seen_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_auth_headers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        // 0 = normal strict role (rejects wrong ext, accepts expected_ext)
        // 1 = permissive role (accepts ANY ExternalId -> #10405 must refuse!)
        // 2 = GetCallerIdentity fails (503) -> fail-closed
        // 3 = AssumeRole returns 403 AccessDenied containing internal IAM ARN -> must redact!
        // 4 = AssumeRole returns 429 Throttling -> retryable rate-limit message
        let mode = Arc::new(AtomicUsize::new(0));

        let app = Router::new().fallback(any({
            let mode = Arc::clone(&mode);
            let seen_bodies = Arc::clone(&seen_bodies);
            let seen_auth_headers = Arc::clone(&seen_auth_headers);
            let expected_ext = expected_ext.clone();
            move |headers: axum::http::HeaderMap, body: Bytes| {
                let mode = Arc::clone(&mode);
                let seen_bodies = Arc::clone(&seen_bodies);
                let seen_auth_headers = Arc::clone(&seen_auth_headers);
                let expected_ext = expected_ext.clone();
                async move {
                    let text = String::from_utf8_lossy(&body).to_string();
                    seen_bodies.lock().push(text.clone());
                    if let Some(auth) = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                    {
                        seen_auth_headers.lock().push(auth.to_owned());
                    }
                    let m = mode.load(Ordering::SeqCst);
                    if text.contains("Action=GetCallerIdentity") {
                        if m == 2 {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                "<ErrorResponse><Error><Code>ServiceUnavailable</Code><Message>STS down</Message></Error></ErrorResponse>",
                            );
                        }
                        return (
                            StatusCode::OK,
                            "<GetCallerIdentityResponse><GetCallerIdentityResult>\
                             <Account>111122223333</Account>\
                             <Arn>arn:aws:sts::111122223333:assumed-role/oneuptime-internal/pod-1</Arn>\
                             </GetCallerIdentityResult></GetCallerIdentityResponse>",
                        );
                    }
                    match m {
                        0 => {
                            let is_real = text.contains(&format!("ExternalId={expected_ext}"));
                            if is_real {
                                (
                                    StatusCode::OK,
                                    "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                                     <AccessKeyId>ASIASTRICT123</AccessKeyId>\
                                     <SecretAccessKey>SECRETSTRICT</SecretAccessKey>\
                                     <SessionToken>TOKSTRICT</SessionToken>\
                                     <Expiration>2099-01-01T00:00:00Z</Expiration>\
                                     </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                                )
                            } else {
                                (
                                    StatusCode::FORBIDDEN,
                                    "<ErrorResponse><Error><Code>AccessDenied</Code><Message>User: arn:aws:iam::111122223333:user/secret-internal-user is not authorized to perform: sts:AssumeRole</Message></Error></ErrorResponse>",
                                )
                            }
                        }
                        1 => (
                            StatusCode::OK,
                            "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                             <AccessKeyId>ASIALEAKED</AccessKeyId>\
                             <SecretAccessKey>SECRETLEAKED</SecretAccessKey>\
                             <SessionToken>TOKLEAKED</SessionToken>\
                             <Expiration>2099-01-01T00:00:00Z</Expiration>\
                             </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                        ),
                        3 => (
                            StatusCode::FORBIDDEN,
                            "<ErrorResponse><Error><Code>AccessDenied</Code><Message>User: arn:aws:iam::111122223333:user/oneuptime-internal-identity is not authorized to perform: sts:AssumeRole on resource</Message></Error></ErrorResponse>",
                        ),
                        _ => (
                            StatusCode::TOO_MANY_REQUESTS,
                            "<ErrorResponse><Error><Code>Throttling</Code><Message>Rate exceeded for arn:aws:iam::111122223333:user/internal</Message></Error></ErrorResponse>",
                        ),
                    }
                }
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // 1) CLOUD_CONNECT_AWS_* takes precedence over AWS_ACCESS_KEY_ID and formats :root principal.
        let mut client = AwsStsClient {
            sts_origin_override: Some(base.clone()),
            chain: Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
                env: AwsEnvironment::Given(BTreeMap::from([
                    (
                        CLOUD_CONNECT_AWS_ACCESS_KEY_ID_ENV.to_owned(),
                        "AKIACLOUDCONNECTKEY".to_owned(),
                    ),
                    (
                        CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY_ENV.to_owned(),
                        "cloud-connect-secret".to_owned(),
                    ),
                    (AWS_ACCESS_KEY_ID_ENV.to_owned(), "AKIAFALLBACK".to_owned()),
                    (
                        AWS_SECRET_ACCESS_KEY_ENV.to_owned(),
                        "fallback-secret".to_owned(),
                    ),
                    (AWS_EC2_METADATA_DISABLED_ENV.to_owned(), "true".to_owned()),
                ])),
                ..AwsChainOptions::default()
            })),
            ..AwsStsClient::default()
        };
        client.set_role_check_cache(Arc::new(LocalCacheBackend::new(64)));

        let principal = client
            .get_server_trusted_principal_arn()
            .await
            .ok_or("expected trusted principal")?;
        assert_eq!(principal, "arn:aws:iam::111122223333:root");
        assert!(
            seen_auth_headers
                .lock()
                .iter()
                .any(|h| h.contains("Credential=AKIACLOUDCONNECTKEY/")),
            "CLOUD_CONNECT_AWS_ACCESS_KEY_ID must sign STS requests over AWS_ACCESS_KEY_ID"
        );

        // 2) Same-account role MUST be refused without calling AssumeRole.
        seen_bodies.lock().clear();
        let Err(same_acct_err) = client
            .assume_amazon_ses_role(&AmazonSesRoleAssumeInput {
                project_id,
                config_id,
                role_arn: "arn:aws:iam::111122223333:role/OperatorsSesRole",
                region: "us-east-1",
                checks_afresh: false,
            })
            .await
        else {
            return Err("same-account role must be refused".into());
        };
        assert_eq!(same_acct_err.message, AMAZON_SES_ROLE_IN_SERVER_ACCOUNT);
        assert!(!same_acct_err.is_retryable);
        assert!(
            !seen_bodies
                .lock()
                .iter()
                .any(|b| b.contains("Action=AssumeRole")),
            "AssumeRole must never be called for a same-account role"
        );

        // 3) Permissive role (takes ANY ExternalId) MUST be refused by #10405 probe & cached.
        mode.store(1, Ordering::SeqCst);
        seen_bodies.lock().clear();
        let Err(permissive_err) = client
            .assume_amazon_ses_role(&AmazonSesRoleAssumeInput {
                project_id,
                config_id,
                role_arn: "arn:aws:iam::222233334444:role/PermissiveRole",
                region: "us-east-1",
                checks_afresh: false,
            })
            .await
        else {
            return Err("permissive role must be refused".into());
        };
        assert_eq!(permissive_err.message, AMAZON_SES_ROLE_WITHOUT_EXTERNAL_ID);
        {
            let bodies = seen_bodies.lock();
            assert_eq!(bodies.len(), 1, "only probe call should run");
            assert!(bodies[0].contains("DurationSeconds=900"));
            assert!(bodies[0].contains("Policy="));
            assert!(bodies[0].contains("Deny"));
        }
        // Second attempt uses cached refusal without calling STS again.
        seen_bodies.lock().clear();
        let Err(cached_refusal) = client
            .assume_amazon_ses_role(&AmazonSesRoleAssumeInput {
                project_id,
                config_id,
                role_arn: "arn:aws:iam::222233334444:role/PermissiveRole",
                region: "us-east-1",
                checks_afresh: false,
            })
            .await
        else {
            return Err("cached refusal must hold".into());
        };
        assert_eq!(cached_refusal.message, AMAZON_SES_ROLE_WITHOUT_EXTERNAL_ID);
        assert!(seen_bodies.lock().is_empty());

        // 4) Strict role passes #10405 probe (AccessDenied on random ext), then assumes with real ext.
        mode.store(0, Ordering::SeqCst);
        seen_bodies.lock().clear();
        let creds = client
            .assume_amazon_ses_role(&AmazonSesRoleAssumeInput {
                project_id,
                config_id,
                role_arn: "arn:aws:iam::222233334444:role/StrictSesRole",
                region: "eu-west-1",
                checks_afresh: false,
            })
            .await?;
        assert_eq!(creds.access_key_id, "ASIASTRICT123");
        {
            let bodies = seen_bodies.lock();
            assert_eq!(bodies.len(), 2, "probe + real AssumeRole");
            assert!(bodies[0].contains("DurationSeconds=900"));
            assert!(bodies[0].contains("Policy="));
            assert!(bodies[1].contains(&format!("ExternalId={expected_ext}")));
            assert!(bodies[1].contains("DurationSeconds=3600"));
            assert!(!bodies[1].contains("Policy="));
        }

        // 5) Raw AWS STS errors containing OneUptime's internal IAM ARN MUST be redacted.
        mode.store(3, Ordering::SeqCst);
        let Err(denied_err) = client
            .assume_amazon_ses_role(&AmazonSesRoleAssumeInput {
                project_id,
                config_id: "cfg-denied",
                role_arn: "arn:aws:iam::333344445555:role/DeniedRole",
                region: "us-east-1",
                checks_afresh: true,
            })
            .await
        else {
            return Err("denied role must fail".into());
        };
        assert_eq!(denied_err.message, AMAZON_SES_ROLE_SIGN_IN_NOT_PERMITTED);
        assert!(
            !denied_err.message.contains("111122223333")
                && !denied_err.message.contains("oneuptime-internal-identity"),
            "error must never leak server IAM ARN: {}",
            denied_err.message
        );

        // Throttling during probe must return retryable checkRateLimited without leaking ARN.
        mode.store(4, Ordering::SeqCst);
        let Err(throttle_err) = client
            .assume_amazon_ses_role(&AmazonSesRoleAssumeInput {
                project_id,
                config_id: "cfg-throttled",
                role_arn: "arn:aws:iam::444455556666:role/ThrottledRole",
                region: "us-east-1",
                checks_afresh: true,
            })
            .await
        else {
            return Err("throttled probe must fail".into());
        };
        assert_eq!(throttle_err.message, AMAZON_SES_ROLE_CHECK_RATE_LIMITED);
        assert!(throttle_err.is_retryable);
        assert!(!throttle_err.message.contains("111122223333"));

        // 6) GetCallerIdentity failure MUST fail closed (AMAZON_SES_SERVER_ACCOUNT_UNKNOWN).
        let client = AwsStsClient {
            sts_origin_override: Some(base.clone()),
            chain: Arc::clone(&client.chain),
            ..AwsStsClient::default()
        };
        mode.store(2, Ordering::SeqCst);
        let Err(fail_closed) = client
            .assume_amazon_ses_role(&AmazonSesRoleAssumeInput {
                project_id,
                config_id,
                role_arn: "arn:aws:iam::222233334444:role/StrictSesRole",
                region: "us-east-1",
                checks_afresh: false,
            })
            .await
        else {
            return Err("unknown server account must fail closed".into());
        };
        assert_eq!(fail_closed.message, AMAZON_SES_SERVER_ACCOUNT_UNKNOWN);
        assert!(fail_closed.is_retryable);

        srv.abort();
        Ok(())
    }
}
