//! AWS: an EC2 instance or an RDS database stopped, and started again (Node's
//! `Cloud/AwsSavingsActions.ts`), signed in as the connection says: with its access key,
//! or through its role with the project's own external id (`AwsSts.ts`), which is used
//! only once the role is seen to require it.

use super::cloud::{scrub, split_list, CloudError, ConnectionSettings, FailureKind, StepOutcome};
use super::clouds::{Clouds, Run, KIND_STOP_DATABASE, KIND_STOP_INSTANCE};
use super::target::{TYPE_DATABASE, TYPE_INSTANCE};
use super::xml::{read_children, read_tag, read_tags};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Instant;

const PROVIDER_TITLE: &str = "AWS";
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
fn sts_region(settings: &ConnectionSettings) -> &'static str {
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
            &format!("{PROVIDER_TITLE} {step} failed with HTTP {status}: {detail}"),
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

/// A call to one AWS query API, signed with `keys`.
struct Query<'a> {
    keys: &'a AwsKeys,
    service: &'a str,
    region: &'a str,
    step: &'a str,
    /// Whether sending it again after a failure for now cannot do its work twice.
    safe_to_repeat: bool,
}

async fn send(
    clouds: &Clouds,
    query: &Query<'_>,
    fields: &[(&str, String)],
) -> Result<String, CloudError> {
    let url = clouds.endpoints.aws(query.service, query.region);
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
    pub(crate) fn keys(&self) -> &AwsKeys {
        &self.keys
    }
}

fn is_role(settings: &ConnectionSettings) -> bool {
    settings.config_text("authMethod") != "aws-access-key"
}

fn is_organization(settings: &ConnectionSettings) -> bool {
    settings.config_text("readScope") == "organization" && is_role(settings)
}

/// The role a member account is read with: the same role, by name, in that account.
fn role_for_account(role_arn: &str, account: &str) -> String {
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
        .unwrap_or_else(|_| now + ChronoDuration::seconds(ROLE_SESSION_SECONDS));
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

/// AWS refused the call: which permission, and how the connection grants it.
fn explain(error: CloudError, call: &AwsCall, iam_action: &str, what: &str) -> CloudError {
    if error.kind != FailureKind::Permission {
        return error;
    }
    CloudError {
        message: format!(
            "AWS refused {iam_action} on {what}: {} may not call it. Set the connection's Savings actions to on, and run its setup command again.",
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
            safe_to_repeat,
        },
        &all,
    )
    .await
}

/// An instance's state (`running`, `stopped`, ...), or `None` when it is gone.
async fn describe_instance(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<String>, CloudError> {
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
    let set = read_tags(&text, "instancesSet");
    let items = read_tags(set.first().map(String::as_str).unwrap_or(""), "item");
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let state = read_tags(item, "instanceState");
    Ok(Some(read_tag(
        state.first().map(String::as_str).unwrap_or(""),
        "name",
    )))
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

async fn stop_instance(
    clouds: &Clouds,
    call: &AwsCall,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    let id = run.target.id.as_str();
    let state = describe_instance(clouds, call, id).await?;
    let Some(state) = state.filter(|s| s != "terminated" && s != "shutting-down") else {
        return Err(instance_gone(id));
    };
    if state == "stopped" || state == "stopping" {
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
    let state = describe_instance(clouds, call, id).await?;
    let Some(state) = state.filter(|s| s != "terminated" && s != "shutting-down") else {
        return Err(instance_gone(id));
    };
    if state == "running" || state == "pending" {
        return Ok(StepOutcome::done(
            run.progress,
            false,
            format!("Instance {id} was already running; nothing changed."),
        ));
    }
    if state == "stopping" {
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

/// A database's status (`available`, `stopped`, ...), or `None` when it is gone.
async fn describe_database(
    clouds: &Clouds,
    call: &AwsCall,
    id: &str,
) -> Result<Option<String>, CloudError> {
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
    Ok(Some(
        read_children(instance, "DBInstanceStatus")
            .into_iter()
            .next()
            .unwrap_or_default(),
    ))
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
    let Some(status) = describe_database(clouds, call, id).await? else {
        return Err(database_gone(id));
    };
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
    let Some(status) = describe_database(clouds, call, id).await? else {
        return Err(database_gone(id));
    };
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
    if !matches!(run.kind, KIND_STOP_INSTANCE | KIND_STOP_DATABASE) {
        return Err(super::clouds::not_ported(run.kind));
    }
    let call = sign_in(clouds, settings, &run.target.location, &run.target.account).await?;
    match run.kind {
        KIND_STOP_INSTANCE => {
            expect_type(run, TYPE_INSTANCE)?;
            stop_instance(clouds, &call, run).await
        }
        KIND_STOP_DATABASE => {
            expect_type(run, TYPE_DATABASE)?;
            stop_database(clouds, &call, run).await
        }
        other => Err(super::clouds::not_ported(other)),
    }
}

/// Takes one step of a change back in AWS.
pub async fn undo(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    run: &Run<'_>,
) -> Result<StepOutcome, CloudError> {
    if !matches!(run.kind, KIND_STOP_INSTANCE | KIND_STOP_DATABASE) {
        return Err(super::clouds::not_ported(run.kind));
    }
    let call = sign_in(clouds, settings, &run.target.location, &run.target.account).await?;
    match run.kind {
        KIND_STOP_INSTANCE => {
            expect_type(run, TYPE_INSTANCE)?;
            start_instance(clouds, &call, run).await
        }
        KIND_STOP_DATABASE => {
            expect_type(run, TYPE_DATABASE)?;
            start_database(clouds, &call, run).await
        }
        other => Err(super::clouds::not_ported(other)),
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
