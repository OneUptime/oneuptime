//! AWS IAM & CloudTrail read-back for security case account-change checks
//! (`AwsIamUsers.ts`, `AwsAccountChanges.ts`, and AWS sections of `AccountChangeReadBack.ts`).

use crate::security_case_step_checks::helpers::{
    get_aws_identity_provider_id, get_aws_trusted_identity_providers,
    get_aws_trusted_outside_accounts, is_same_aws_policy, read_aws_policy_document, AccountChange,
    AccountChangeKind, AccountChangeProvider, AccountChangeSubject, AwsTrustedIdentityProvider,
    AWS_EVERY_ACCOUNT,
};
use crate::security_case_step_checks::types::{
    AccountChangeAnswer, AccountChangeFacts, AccountChangePolicyDocument, AccountChangeReader,
    AccountChangeState, AccountChangeUnknownReason,
};
use chrono::{DateTime, Utc};
use ou_domain_core::cloud_savings::aws::{
    self, caller_identity, error_code, is_organization, sign_in, sts_region, AwsKeys,
};
use ou_domain_core::cloud_savings::cloud::{
    split_list, CloudError, ConnectionSettings, FailureKind,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::target::is_aws_region;
use ou_domain_core::cloud_savings::xml::{read_children, read_tag};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// Provider title for IAM error messages (`AWS_IAM_PROVIDER_TITLE`).
pub const AWS_IAM_PROVIDER_TITLE: &str = "AWS IAM";
/// Provider title for CloudTrail error messages (`AWS_CLOUDTRAIL_PROVIDER_TITLE`).
pub const AWS_CLOUDTRAIL_PROVIDER_TITLE: &str = "AWS CloudTrail";
/// Config key enabling IAM read-back on a `CloudConnection` (`SECURITY_CASE_CHECKS_FIELD_KEY`).
pub const SECURITY_CASE_CHECKS_FIELD_KEY: &str = "securityCaseChecks";
/// Maximum pages per IAM list call (`AWS_IAM_MAX_LIST_PAGES`).
pub const AWS_IAM_MAX_LIST_PAGES: usize = 5;
/// Maximum CloudTrail event-history lookups per session (`AWS_IAM_EVENT_HISTORY_MAX_REQUESTS`).
pub const AWS_IAM_EVENT_HISTORY_MAX_REQUESTS: usize = 10;
/// Maximum AWS connections read for a case (`AWS_ACCOUNT_CHANGE_CONNECTIONS_MAX`).
pub const AWS_ACCOUNT_CHANGE_CONNECTIONS_MAX: i64 = 20;
/// Clock leeway for IAM login profile creation vs CloudTrail event (`AWS_LOGIN_PROFILE_LEEWAY_MS`).
pub const AWS_LOGIN_PROFILE_LEEWAY_MS: i64 = 5 * 60 * 1000;

const IAM_VERSION: &str = "2010-05-08";
const IAM_PAGE_SIZE: usize = 1000;
const DEFAULT_MAX_REQUESTS: usize = 80;
const DEFAULT_MAX_DURATION_SECS: u64 = 60;
const CLOUD_ACCOUNTS_MAX: i64 = 50;
const NO_SUCH_ENTITY: &str = "NoSuchEntity";
const CLOUDTRAIL_LOOKUP_TARGET: &str =
    "com.amazonaws.cloudtrail.v20131101.CloudTrail_20131101.LookupEvents";

const JS_ENCODE_URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// AWS partition (`AwsPartition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwsPartition {
    /// Commercial `aws`.
    Aws,
    /// GovCloud `aws-us-gov`.
    AwsUsGov,
    /// China `aws-cn`.
    AwsCn,
}

impl AwsPartition {
    /// Partition name for `region` (`getAwsPartition`).
    pub fn of_region(region: &str) -> Self {
        let lower = region.trim().to_ascii_lowercase();
        if lower.starts_with("us-gov-") {
            Self::AwsUsGov
        } else if lower.starts_with("cn-") {
            Self::AwsCn
        } else {
            Self::Aws
        }
    }

    /// IAM signing region for this partition (`getIamEndpoint().region`).
    pub const fn iam_region(self) -> &'static str {
        match self {
            Self::Aws => "us-east-1",
            Self::AwsUsGov => "us-gov-west-1",
            Self::AwsCn => "cn-north-1",
        }
    }

    /// AWS console host for this partition (`getAwsConsoleHost`).
    pub const fn console_host(self) -> &'static str {
        match self {
            Self::Aws => "console.aws.amazon.com",
            Self::AwsUsGov => "console.amazonaws-us-gov.com",
            Self::AwsCn => "console.amazonaws.cn",
        }
    }
}

/// Whether `config["securityCaseChecks"]` enables IAM read-back (`isCloudConnectionSecurityCaseChecksOn`).
pub fn is_cloud_connection_security_case_checks_on(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str) == Some("on")
}

/// Partition of an AWS connection (`getAwsIamPartition`).
pub fn get_aws_iam_partition(settings: &ConnectionSettings) -> AwsPartition {
    let role_arn = settings.config_text("roleArn");
    if role_arn.starts_with("arn:") {
        match role_arn.split(':').nth(1).unwrap_or("") {
            "aws-us-gov" => return AwsPartition::AwsUsGov,
            "aws-cn" => return AwsPartition::AwsCn,
            "aws" => return AwsPartition::Aws,
            _ => {}
        }
    }
    let first_region = split_list(&settings.config_text("regions"))
        .into_iter()
        .next()
        .unwrap_or_else(|| "us-east-1".to_string());
    AwsPartition::of_region(&first_region)
}

/// Region for looking up a CloudTrail event (`getAwsEventHistoryRegion`).
pub fn get_aws_event_history_region(partition: AwsPartition, region: &str) -> String {
    let named = region.trim();
    if is_aws_region(named) && AwsPartition::of_region(named) == partition {
        named.to_string()
    } else {
        partition.iam_region().to_string()
    }
}

/// AWS console URL for an IAM user (`getAwsIamUserUrl`).
pub fn get_aws_iam_user_url(partition: AwsPartition, user_name: &str) -> String {
    format!(
        "https://{}/iam/home#/users/details/{}",
        partition.console_host(),
        utf8_percent_encode(user_name, JS_ENCODE_URI_COMPONENT)
    )
}

/// AWS console URL for an IAM role (`getAwsIamRoleUrl`).
pub fn get_aws_iam_role_url(partition: AwsPartition, role_name: &str) -> String {
    format!(
        "https://{}/iam/home#/roles/details/{}",
        partition.console_host(),
        utf8_percent_encode(role_name, JS_ENCODE_URI_COMPONENT)
    )
}

/// Request and time budget for an IAM or CloudTrail session (`CloudReadBudget`).
#[derive(Debug)]
pub struct IamReadBudget {
    max_requests: usize,
    max_duration: StdDuration,
    requests: AtomicUsize,
    started_at: Instant,
}

impl IamReadBudget {
    /// Creates a new budget.
    pub fn new(max_requests: usize, max_duration: StdDuration) -> Self {
        Self {
            max_requests,
            max_duration,
            requests: AtomicUsize::new(0),
            started_at: Instant::now(),
        }
    }

    fn spend(&self) -> Result<(), IamError> {
        if self.started_at.elapsed() >= self.max_duration {
            return Err(IamError::BudgetSpent);
        }
        let prev = self.requests.fetch_add(1, Ordering::Relaxed);
        if prev >= self.max_requests {
            return Err(IamError::BudgetSpent);
        }
        Ok(())
    }
}

/// Error from an AWS IAM or CloudTrail read-back call.
#[derive(Debug, Clone)]
pub enum IamError {
    /// Connection lacks permission for `action` (`AwsIamAccessNotGranted`).
    AccessNotGranted {
        /// AWS action (e.g. `"iam:GetUser"`, `"cloudtrail:LookupEvents"`).
        action: String,
        /// `"The role"` or `"The access key"`.
        subject: &'static str,
    },
    /// Session request or time budget exhausted (`CloudReadBudgetSpent`).
    BudgetSpent,
    /// Any other AWS API or parsing error.
    Other(String),
}

impl IamError {
    /// Human-readable error message.
    pub fn message(&self) -> String {
        match self {
            Self::AccessNotGranted { action, subject } => format!(
                "AWS refused {action}: {} may not call it. Turn on Security case checks for the connection, and run its setup command again.",
                subject.to_ascii_lowercase()
            ),
            Self::BudgetSpent => "AWS IAM read budget exhausted.".to_string(),
            Self::Other(msg) => msg.clone(),
        }
    }
}

/// Signed-in session for one AWS account's IAM and CloudTrail event history (`AwsIamSession`).
#[derive(Debug)]
pub struct AwsIamSession {
    /// Cloud HTTP client and endpoint resolver.
    pub clouds: Arc<Clouds>,
    /// Temporary or static AWS credentials for the account.
    pub keys: AwsKeys,
    /// IAM read budget.
    pub budget: IamReadBudget,
    /// CloudTrail event-history budget (`#11551`).
    pub event_history_budget: Option<IamReadBudget>,
    /// Partition of the account.
    pub partition: AwsPartition,
    /// Account ID being read.
    pub account_id: String,
    /// `"The role"` or `"The access key"`.
    pub subject: &'static str,
}

impl AwsIamSession {
    /// Opens an IAM session for `account_id` using `settings` (`openAwsIamSession`).
    pub async fn open(
        clouds: Arc<Clouds>,
        settings: &ConnectionSettings,
        account_id: &str,
    ) -> Result<Self, CloudError> {
        let partition = get_aws_iam_partition(settings);
        let region = partition.iam_region();
        let call = sign_in(&clouds, settings, region, account_id).await?;
        Ok(Self {
            clouds,
            keys: call.keys().clone(),
            budget: IamReadBudget::new(
                DEFAULT_MAX_REQUESTS,
                StdDuration::from_secs(DEFAULT_MAX_DURATION_SECS),
            ),
            event_history_budget: Some(IamReadBudget::new(
                AWS_IAM_EVENT_HISTORY_MAX_REQUESTS,
                StdDuration::from_secs(DEFAULT_MAX_DURATION_SECS),
            )),
            partition,
            account_id: account_id.to_string(),
            subject: call.subject(),
        })
    }
}

fn is_valid_cloudtrail_event_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

async fn iam_read(
    session: &AwsIamSession,
    action: &str,
    body: &[(&str, String)],
    step: &str,
    missing_is_null: bool,
) -> Result<Option<String>, IamError> {
    session.budget.spend()?;
    let region = session.partition.iam_region();
    let url = session.clouds.endpoints.aws_iam(region);
    let mut fields: Vec<(&str, String)> = Vec::with_capacity(body.len() + 2);
    fields.push(("Action", action.to_string()));
    fields.extend(body.iter().map(|(k, v)| (*k, v.clone())));
    fields.push(("Version", IAM_VERSION.to_string()));

    match aws::send_aws_query(
        &session.clouds,
        &session.keys,
        "iam",
        region,
        Some(&url),
        &fields,
        step,
        true,
    )
    .await
    {
        Ok(xml) => Ok(Some(xml)),
        Err(err) => {
            if missing_is_null && error_code(&err.body) == NO_SUCH_ENTITY {
                return Ok(None);
            }
            if err.kind == FailureKind::Permission {
                return Err(IamError::AccessNotGranted {
                    action: format!("iam:{action}"),
                    subject: session.subject,
                });
            }
            Err(IamError::Other(err.message))
        }
    }
}

async fn iam_list<T, F>(
    session: &AwsIamSession,
    action: &str,
    of_key: &str,
    of_value: &str,
    step: &str,
    read_page: F,
) -> Result<Option<Vec<T>>, IamError>
where
    F: Fn(&str) -> Vec<T>,
{
    let mut items = Vec::new();
    let mut marker = String::new();
    for _ in 0..AWS_IAM_MAX_LIST_PAGES {
        let mut body = vec![
            (of_key, of_value.to_string()),
            ("MaxItems", IAM_PAGE_SIZE.to_string()),
        ];
        if !marker.is_empty() {
            body.push(("Marker", marker.clone()));
        }
        let Some(text) = iam_read(session, action, &body, step, true).await? else {
            return Ok(None);
        };
        items.extend(read_page(&text));
        let next = read_tag(&text, "Marker");
        if !read_tag(&text, "IsTruncated").eq_ignore_ascii_case("true")
            || next.is_empty()
            || next == marker
        {
            return Ok(Some(items));
        }
        marker = next;
    }
    Err(IamError::Other(format!(
        "{AWS_IAM_PROVIDER_TITLE} listed more for {of_value} than OneUptime reads, so it could not tell whether the change is still there."
    )))
}

fn read_members(xml: &str, list_tag: &str) -> Vec<String> {
    read_children(&read_tag(xml, list_tag), "member")
}

/// IAM user lookup result (`AwsIamUser`).
#[derive(Debug, Clone)]
pub struct AwsIamUser {
    pub user_name: String,
    pub user_id: String,
    pub arn: String,
}

/// Looks up an IAM user (`getAwsIamUser`).
pub async fn get_aws_iam_user(
    session: &AwsIamSession,
    user_name: &str,
) -> Result<Option<AwsIamUser>, IamError> {
    let Some(text) = iam_read(
        session,
        "GetUser",
        &[("UserName", user_name.to_string())],
        "IAM user lookup",
        true,
    )
    .await?
    else {
        return Ok(None);
    };
    let user = read_tag(&text, "User");
    let found_name = read_tag(&user, "UserName");
    Ok(Some(AwsIamUser {
        user_name: if found_name.is_empty() {
            user_name.to_string()
        } else {
            found_name
        },
        user_id: read_tag(&user, "UserId"),
        arn: read_tag(&user, "Arn"),
    }))
}

/// IAM access key metadata (`AwsIamAccessKey`).
#[derive(Debug, Clone)]
pub struct AwsIamAccessKey {
    pub access_key_id: String,
    pub status: String,
}

impl AwsIamAccessKey {
    /// Whether the key is active (`isAwsIamAccessKeyActive`).
    pub fn is_active(&self) -> bool {
        self.status.eq_ignore_ascii_case("active")
    }
}

/// Lists access keys of an IAM user (`listAwsIamAccessKeys`).
pub async fn list_aws_iam_access_keys(
    session: &AwsIamSession,
    user_name: &str,
) -> Result<Option<Vec<AwsIamAccessKey>>, IamError> {
    iam_list(
        session,
        "ListAccessKeys",
        "UserName",
        user_name,
        "IAM access key list",
        |xml| {
            read_members(xml, "AccessKeyMetadata")
                .into_iter()
                .map(|m| AwsIamAccessKey {
                    access_key_id: read_tag(&m, "AccessKeyId"),
                    status: read_tag(&m, "Status"),
                })
                .collect()
        },
    )
    .await
}

/// IAM console login profile (`AwsIamLoginProfile`).
#[derive(Debug, Clone)]
pub struct AwsIamLoginProfile {
    pub created_at: Option<DateTime<Utc>>,
}

/// Looks up an IAM user's console login profile (`getAwsIamLoginProfile`).
pub async fn get_aws_iam_login_profile(
    session: &AwsIamSession,
    user_name: &str,
) -> Result<Option<AwsIamLoginProfile>, IamError> {
    let Some(text) = iam_read(
        session,
        "GetLoginProfile",
        &[("UserName", user_name.to_string())],
        "IAM console password lookup",
        true,
    )
    .await?
    else {
        return Ok(None);
    };
    let profile = read_tag(&text, "LoginProfile");
    let raw_date = read_tag(&profile, "CreateDate");
    let created_at = DateTime::parse_from_rfc3339(raw_date.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc));
    Ok(Some(AwsIamLoginProfile { created_at }))
}

/// Managed IAM policy attachment (`AwsIamAttachedPolicy`).
#[derive(Debug, Clone)]
pub struct AwsIamAttachedPolicy {
    pub policy_name: String,
    pub policy_arn: String,
}

/// Lists managed policies attached to a user (`listAwsIamAttachedUserPolicies`).
pub async fn list_aws_iam_attached_user_policies(
    session: &AwsIamSession,
    user_name: &str,
) -> Result<Option<Vec<AwsIamAttachedPolicy>>, IamError> {
    iam_list(
        session,
        "ListAttachedUserPolicies",
        "UserName",
        user_name,
        "IAM attached policy list",
        |xml| {
            read_members(xml, "AttachedPolicies")
                .into_iter()
                .map(|m| AwsIamAttachedPolicy {
                    policy_name: read_tag(&m, "PolicyName"),
                    policy_arn: read_tag(&m, "PolicyArn"),
                })
                .collect()
        },
    )
    .await
}

/// Lists inline policy names of a user (`listAwsIamUserPolicyNames`).
pub async fn list_aws_iam_user_policy_names(
    session: &AwsIamSession,
    user_name: &str,
) -> Result<Option<Vec<String>>, IamError> {
    iam_list(
        session,
        "ListUserPolicies",
        "UserName",
        user_name,
        "IAM inline policy list",
        |xml| {
            read_members(xml, "PolicyNames")
                .into_iter()
                .filter(|n| !n.is_empty())
                .collect()
        },
    )
    .await
}

/// Reads an inline policy document of a user (`getAwsIamUserPolicyDocument`).
pub async fn get_aws_iam_user_policy_document(
    session: &AwsIamSession,
    user_name: &str,
    policy_name: &str,
) -> Result<Option<String>, IamError> {
    let text = iam_read(
        session,
        "GetUserPolicy",
        &[
            ("UserName", user_name.to_string()),
            ("PolicyName", policy_name.to_string()),
        ],
        "IAM inline policy document lookup",
        true,
    )
    .await?;
    Ok(text.map(|xml| read_tag(&xml, "PolicyDocument")))
}

/// IAM group entry (`AwsIamGroup`).
#[derive(Debug, Clone)]
pub struct AwsIamGroup {
    pub group_name: String,
    pub group_id: String,
}

/// Lists groups for an IAM user (`listAwsIamGroupsForUser`).
pub async fn list_aws_iam_groups_for_user(
    session: &AwsIamSession,
    user_name: &str,
) -> Result<Option<Vec<AwsIamGroup>>, IamError> {
    iam_list(
        session,
        "ListGroupsForUser",
        "UserName",
        user_name,
        "IAM group list",
        |xml| {
            read_members(xml, "Groups")
                .into_iter()
                .map(|m| AwsIamGroup {
                    group_name: read_tag(&m, "GroupName"),
                    group_id: read_tag(&m, "GroupId"),
                })
                .collect()
        },
    )
    .await
}

/// Lists MFA device serial numbers for an IAM user (`listAwsIamMfaDevices`).
pub async fn list_aws_iam_mfa_devices(
    session: &AwsIamSession,
    user_name: &str,
) -> Result<Option<Vec<String>>, IamError> {
    iam_list(
        session,
        "ListMFADevices",
        "UserName",
        user_name,
        "IAM MFA device list",
        |xml| {
            read_members(xml, "MFADevices")
                .into_iter()
                .map(|m| read_tag(&m, "SerialNumber"))
                .collect()
        },
    )
    .await
}

/// IAM role lookup result (`AwsIamRole`).
#[derive(Debug, Clone)]
pub struct AwsIamRole {
    pub role_name: String,
    pub role_id: String,
    pub arn: String,
    pub trust_policy: String,
}

/// Looks up an IAM role (`getAwsIamRole`).
pub async fn get_aws_iam_role(
    session: &AwsIamSession,
    role_name: &str,
) -> Result<Option<AwsIamRole>, IamError> {
    let Some(text) = iam_read(
        session,
        "GetRole",
        &[("RoleName", role_name.to_string())],
        "IAM role lookup",
        true,
    )
    .await?
    else {
        return Ok(None);
    };
    let role = read_tag(&text, "Role");
    let found_name = read_tag(&role, "RoleName");
    Ok(Some(AwsIamRole {
        role_name: if found_name.is_empty() {
            role_name.to_string()
        } else {
            found_name
        },
        role_id: read_tag(&role, "RoleId"),
        arn: read_tag(&role, "Arn"),
        trust_policy: read_tag(&role, "AssumeRolePolicyDocument"),
    }))
}

/// Lists managed policies attached to a role (`listAwsIamAttachedRolePolicies`).
pub async fn list_aws_iam_attached_role_policies(
    session: &AwsIamSession,
    role_name: &str,
) -> Result<Option<Vec<AwsIamAttachedPolicy>>, IamError> {
    iam_list(
        session,
        "ListAttachedRolePolicies",
        "RoleName",
        role_name,
        "IAM role attached policy list",
        |xml| {
            read_members(xml, "AttachedPolicies")
                .into_iter()
                .map(|m| AwsIamAttachedPolicy {
                    policy_name: read_tag(&m, "PolicyName"),
                    policy_arn: read_tag(&m, "PolicyArn"),
                })
                .collect()
        },
    )
    .await
}

/// Lists inline policy names of a role (`listAwsIamRolePolicyNames`).
pub async fn list_aws_iam_role_policy_names(
    session: &AwsIamSession,
    role_name: &str,
) -> Result<Option<Vec<String>>, IamError> {
    iam_list(
        session,
        "ListRolePolicies",
        "RoleName",
        role_name,
        "IAM role inline policy list",
        |xml| {
            read_members(xml, "PolicyNames")
                .into_iter()
                .filter(|n| !n.is_empty())
                .collect()
        },
    )
    .await
}

/// Reads an inline policy document of a role (`getAwsIamRolePolicyDocument`).
pub async fn get_aws_iam_role_policy_document(
    session: &AwsIamSession,
    role_name: &str,
    policy_name: &str,
) -> Result<Option<String>, IamError> {
    let text = iam_read(
        session,
        "GetRolePolicy",
        &[
            ("RoleName", role_name.to_string()),
            ("PolicyName", policy_name.to_string()),
        ],
        "IAM role inline policy document lookup",
        true,
    )
    .await?;
    Ok(text.map(|xml| read_tag(&xml, "PolicyDocument")))
}

/// Looks up one whole CloudTrail event record by `EventId` (`getAwsCloudTrailEventRecord`, `#11551`).
pub async fn get_aws_cloudtrail_event_record(
    session: &AwsIamSession,
    event_id: &str,
    region: &str,
) -> Result<Option<Map<String, Value>>, IamError> {
    let event_id = event_id.trim();
    let Some(budget) = session.event_history_budget.as_ref() else {
        return Ok(None);
    };
    if !is_valid_cloudtrail_event_id(event_id) {
        return Ok(None);
    }
    budget.spend()?;
    let lookup_region = get_aws_event_history_region(session.partition, region);
    let body = json!({
        "LookupAttributes": [
            { "AttributeKey": "EventId", "AttributeValue": event_id }
        ]
    });
    let answer = match aws::send_aws_json(
        &session.clouds,
        &session.keys,
        "cloudtrail",
        &lookup_region,
        None,
        CLOUDTRAIL_LOOKUP_TARGET,
        "1.1",
        &body,
        &format!("CloudTrail event lookup in {lookup_region}"),
        true,
    )
    .await
    {
        Ok(val) => val,
        Err(err) => {
            if err.kind == FailureKind::Permission {
                return Err(IamError::AccessNotGranted {
                    action: "cloudtrail:LookupEvents".to_string(),
                    subject: session.subject,
                });
            }
            return Err(IamError::Other(err.message));
        }
    };

    let Some(events) = answer.get("Events").and_then(Value::as_array) else {
        return Ok(None);
    };
    for raw in events {
        let Some(found) = raw.as_object() else {
            continue;
        };
        if found.get("EventId").and_then(Value::as_str).map(str::trim) != Some(event_id) {
            continue;
        }
        let parsed = match found.get("CloudTrailEvent") {
            Some(Value::String(s)) => serde_json::from_str::<Value>(s)
                .ok()
                .and_then(|v| v.as_object().cloned()),
            Some(Value::Object(obj)) => Some(obj.clone()),
            _ => None,
        };
        let Some(record) = parsed else {
            return Ok(None);
        };
        if record.get("eventID").and_then(Value::as_str).map(str::trim) == Some(event_id) {
            return Ok(Some(record));
        }
        return Ok(None);
    }
    Ok(None)
}

// ============================================================================
// Policy comparison and AWS IAM account-change read-back (`AccountChangeReadBack.ts`)
// ============================================================================

fn same_text(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

/// Compares an inline policy's current document against the documents written in the case's events
/// (`compareInlinePolicyDocument`, `#11377`).
pub fn compare_inline_policy_document(
    now: &str,
    written: &[String],
) -> AccountChangePolicyDocument {
    let Some(now_doc) = read_aws_policy_document(Some(now)) else {
        return AccountChangePolicyDocument::NotComparable;
    };
    if written.is_empty() {
        return AccountChangePolicyDocument::NotComparable;
    }
    let parsed: Vec<Option<Map<String, Value>>> = written
        .iter()
        .map(|doc| read_aws_policy_document(Some(doc)))
        .collect();
    if let Some(Some(last)) = parsed.last() {
        if is_same_aws_policy(&now_doc, last) {
            return AccountChangePolicyDocument::Attack;
        }
    }
    if parsed.iter().take(parsed.len().saturating_sub(1)).any(|p| {
        p.as_ref()
            .is_some_and(|doc| is_same_aws_policy(&now_doc, doc))
    }) {
        return AccountChangePolicyDocument::Earlier;
    }
    if parsed.iter().all(Option::is_some) {
        AccountChangePolicyDocument::Changed
    } else {
        AccountChangePolicyDocument::NotComparable
    }
}

fn read_record_text<'a>(record: &'a Map<String, Value>, path: &[&str]) -> &'a str {
    let mut cur: Option<&Value> = None;
    for (idx, key) in path.iter().enumerate() {
        cur = if idx == 0 {
            record.get(*key)
        } else {
            cur.and_then(Value::as_object).and_then(|o| o.get(*key))
        };
    }
    cur.and_then(Value::as_str).unwrap_or("")
}

/// Extracts a whole policy document from a CloudTrail record when it matches the attack call
/// (`readRecordedPolicyDocument`, `#11551`).
pub fn read_recorded_policy_document(
    record: &Map<String, Value>,
    change: &AccountChange,
    event_id: &str,
    kept: &str,
) -> Option<String> {
    let kept = kept.trim();
    if event_id.is_empty() || kept.is_empty() {
        return None;
    }
    let param = |name: &str| read_record_text(record, &["requestParameters", name]);
    let account = read_record_text(record, &["recipientAccountId"]);
    let document = param("policyDocument");
    let subject_param = if change.subject == AccountChangeSubject::Role {
        "roleName"
    } else {
        "userName"
    };
    let is_the_call = read_record_text(record, &["eventID"]) == event_id
        && read_record_text(record, &["eventSource"]) == "iam.amazonaws.com"
        && read_record_text(record, &["eventName"]) == change.event_name
        && read_record_text(record, &["errorCode"]).is_empty()
        && (account.is_empty()
            || change.cloud_account_id.is_empty()
            || account == change.cloud_account_id)
        && same_text(param(subject_param), &change.account)
        && (change.kind != AccountChangeKind::Policy
            || same_text(param("policyName"), &change.object_name));

    if is_the_call
        && document.trim_start().starts_with(kept)
        && read_aws_policy_document(Some(document)).is_some()
    {
        Some(document.to_string())
    } else {
        None
    }
}

/// Replaces any truncated policy document with its whole CloudTrail event-history record
/// (`AccountChangeReadBack.readWholePolicyDocuments`, `#11551`).
pub async fn read_whole_policy_documents(
    session: &AwsIamSession,
    change: &AccountChange,
) -> Result<AccountChange, IamError> {
    let mut documents = change.policy_documents.clone();
    for idx in (0..documents.len()).rev() {
        let kept = documents[idx].clone();
        let Some(event) = change.policy_document_events.get(idx) else {
            continue;
        };
        if read_aws_policy_document(Some(&kept)).is_some() || event.event_id.is_empty() {
            continue;
        }
        let record =
            match get_aws_cloudtrail_event_record(session, &event.event_id, &event.region).await {
                Ok(rec) => rec,
                Err(IamError::AccessNotGranted { .. } | IamError::BudgetSpent) => break,
                Err(err) => return Err(err),
            };
        if let Some(rec) = record {
            if let Some(whole) = read_recorded_policy_document(&rec, change, &event.event_id, &kept)
            {
                documents[idx] = whole;
            }
        }
    }
    let mut updated = change.clone();
    updated.policy_documents = documents;
    Ok(updated)
}

fn aws_facts(state: AccountChangeState, url: Option<String>) -> AccountChangeFacts {
    AccountChangeFacts {
        provider: AccountChangeProvider::Aws.as_str().to_string(),
        state,
        reason: None,
        policy_document: None,
        is_account_gone: false,
        holding: Vec::new(),
        trusted: Vec::new(),
        providers: Vec::new(),
        url,
    }
}

fn aws_gone() -> AccountChangeFacts {
    let mut facts = aws_facts(AccountChangeState::Undone, None);
    facts.is_account_gone = true;
    facts
}

/// Reads back an AWS IAM user or role change (`AccountChangeReadBack.readInAws`).
pub async fn read_in_aws(
    session: &AwsIamSession,
    change: &AccountChange,
) -> Result<AccountChangeFacts, IamError> {
    let res = if change.subject == AccountChangeSubject::Role {
        read_iam_role(session, change).await
    } else {
        read_iam_user(session, change).await
    };
    match res {
        Ok(facts) => Ok(facts),
        Err(IamError::AccessNotGranted { .. }) => {
            let mut facts = aws_facts(AccountChangeState::Unknown, None);
            facts.reason = Some(AccountChangeUnknownReason::NotGranted);
            Ok(facts)
        }
        Err(err) => Err(err),
    }
}

async fn read_iam_user(
    session: &AwsIamSession,
    change: &AccountChange,
) -> Result<AccountChangeFacts, IamError> {
    let Some(user) = get_aws_iam_user(session, &change.account).await? else {
        return Ok(aws_gone());
    };
    let url = Some(get_aws_iam_user_url(session.partition, &user.user_name));
    let has = |is_there: bool| {
        aws_facts(
            if is_there {
                AccountChangeState::StillThere
            } else {
                AccountChangeState::Undone
            },
            url.clone(),
        )
    };
    let not_named = || {
        let mut f = aws_facts(AccountChangeState::Unknown, url.clone());
        f.reason = Some(AccountChangeUnknownReason::NotNamed);
        f
    };

    match change.kind {
        AccountChangeKind::Account => Ok(aws_facts(AccountChangeState::StillThere, url)),
        AccountChangeKind::Key => {
            let Some(keys) = list_aws_iam_access_keys(session, &user.user_name).await? else {
                return Ok(aws_gone());
            };
            if change.object_id.is_empty() {
                let active: Vec<&AwsIamAccessKey> = keys.iter().filter(|k| k.is_active()).collect();
                if active.is_empty() {
                    return Ok(aws_facts(AccountChangeState::Undone, url));
                }
                let mut f = aws_facts(AccountChangeState::Unknown, url);
                f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
                f.holding = active
                    .into_iter()
                    .take(5)
                    .map(|k| k.access_key_id.clone())
                    .collect();
                return Ok(f);
            }
            let is_active = keys
                .iter()
                .find(|k| k.access_key_id == change.object_id)
                .is_some_and(AwsIamAccessKey::is_active);
            Ok(has(is_active))
        }
        AccountChangeKind::Password => {
            let Some(profile) = get_aws_iam_login_profile(session, &user.user_name).await? else {
                return Ok(aws_facts(AccountChangeState::Undone, url));
            };
            if let (Some(created_at), Ok(changed_at)) = (
                profile.created_at,
                DateTime::parse_from_rfc3339(&change.time),
            ) {
                if created_at.timestamp_millis()
                    > changed_at.timestamp_millis() + AWS_LOGIN_PROFILE_LEEWAY_MS
                {
                    return Ok(aws_facts(AccountChangeState::Undone, url));
                }
            }
            let mut f = aws_facts(AccountChangeState::Unknown, url);
            f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
            Ok(f)
        }
        AccountChangeKind::Policy => {
            if change.event_name == "AttachUserPolicy" || !change.object_id.is_empty() {
                if change.object_id.is_empty() {
                    return Ok(not_named());
                }
                let Some(attached) =
                    list_aws_iam_attached_user_policies(session, &user.user_name).await?
                else {
                    return Ok(aws_gone());
                };
                return Ok(has(attached
                    .iter()
                    .any(|p| same_text(&p.policy_arn, &change.object_id))));
            }
            if change.object_name.is_empty() {
                return Ok(not_named());
            }
            let names = list_aws_iam_user_policy_names(session, &user.user_name).await?;
            read_inline_policy(session, change, url, names, |policy_name| {
                let user_name = user.user_name.clone();
                async move { get_aws_iam_user_policy_document(session, &user_name, &policy_name).await }
            })
            .await
        }
        AccountChangeKind::Group => {
            if change.object_name.is_empty() {
                return Ok(not_named());
            }
            let Some(groups) = list_aws_iam_groups_for_user(session, &user.user_name).await? else {
                return Ok(aws_gone());
            };
            Ok(has(groups
                .iter()
                .any(|g| same_text(&g.group_name, &change.object_name))))
        }
        AccountChangeKind::MfaDevice => {
            let Some(devices) = list_aws_iam_mfa_devices(session, &user.user_name).await? else {
                return Ok(aws_gone());
            };
            if !change.object_id.is_empty() {
                return Ok(has(devices.iter().any(|s| s == &change.object_id)));
            }
            if devices.is_empty() {
                Ok(aws_facts(AccountChangeState::Undone, url))
            } else {
                let mut f = aws_facts(AccountChangeState::Unknown, url);
                f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
                Ok(f)
            }
        }
        _ => {
            let mut f = aws_facts(AccountChangeState::Unknown, url);
            f.reason = Some(AccountChangeUnknownReason::NotReadBack);
            Ok(f)
        }
    }
}

async fn read_iam_role(
    session: &AwsIamSession,
    change: &AccountChange,
) -> Result<AccountChangeFacts, IamError> {
    let Some(role) = get_aws_iam_role(session, &change.account).await? else {
        return Ok(aws_gone());
    };
    if !change.account_id.is_empty()
        && !role.role_id.is_empty()
        && role.role_id != change.account_id
    {
        return Ok(aws_gone());
    }
    let url = Some(get_aws_iam_role_url(session.partition, &role.role_name));
    let has = |is_there: bool| {
        aws_facts(
            if is_there {
                AccountChangeState::StillThere
            } else {
                AccountChangeState::Undone
            },
            url.clone(),
        )
    };
    let not_named = || {
        let mut f = aws_facts(AccountChangeState::Unknown, url.clone());
        f.reason = Some(AccountChangeUnknownReason::NotNamed);
        f
    };
    let trusts_now = read_aws_policy_document(Some(&role.trust_policy));
    let outside_now = trusts_now
        .as_ref()
        .map(|doc| get_aws_trusted_outside_accounts(doc, &change.cloud_account_id))
        .unwrap_or_default();
    let providers_now = trusts_now
        .as_ref()
        .map(get_aws_trusted_identity_providers)
        .unwrap_or_default();

    match change.kind {
        AccountChangeKind::Account => {
            let mut f = aws_facts(AccountChangeState::StillThere, url);
            f.trusted = outside_now;
            f.providers = providers_now;
            Ok(f)
        }
        AccountChangeKind::Trust => {
            let expanded = if trusts_now.is_some() {
                read_whole_policy_documents(session, change).await?
            } else {
                change.clone()
            };
            Ok(read_iam_trust(
                &expanded,
                trusts_now.as_ref(),
                outside_now,
                providers_now,
                url,
            ))
        }
        AccountChangeKind::Policy => {
            if change.event_name == "AttachRolePolicy" || !change.object_id.is_empty() {
                if change.object_id.is_empty() {
                    return Ok(not_named());
                }
                let Some(attached) =
                    list_aws_iam_attached_role_policies(session, &role.role_name).await?
                else {
                    return Ok(aws_gone());
                };
                return Ok(has(attached
                    .iter()
                    .any(|p| same_text(&p.policy_arn, &change.object_id))));
            }
            if change.object_name.is_empty() {
                return Ok(not_named());
            }
            let names = list_aws_iam_role_policy_names(session, &role.role_name).await?;
            read_inline_policy(session, change, url, names, |policy_name| {
                let role_name = role.role_name.clone();
                async move { get_aws_iam_role_policy_document(session, &role_name, &policy_name).await }
            })
            .await
        }
        _ => {
            let mut f = aws_facts(AccountChangeState::Unknown, url);
            f.reason = Some(AccountChangeUnknownReason::NotReadBack);
            Ok(f)
        }
    }
}

async fn read_inline_policy<F, Fut>(
    session: &AwsIamSession,
    change: &AccountChange,
    url: Option<String>,
    names: Option<Vec<String>>,
    read_doc: F,
) -> Result<AccountChangeFacts, IamError>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<Option<String>, IamError>>,
{
    let Some(names) = names else {
        return Ok(aws_gone());
    };
    let Some(name) = names
        .into_iter()
        .find(|listed| same_text(listed, &change.object_name))
    else {
        return Ok(aws_facts(AccountChangeState::Undone, url));
    };
    if change.policy_documents.is_empty() {
        let mut f = aws_facts(AccountChangeState::Unknown, url);
        f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
        f.policy_document = Some(AccountChangePolicyDocument::NotComparable);
        return Ok(f);
    }
    let document = match read_doc(name).await {
        Ok(doc) => doc,
        Err(IamError::AccessNotGranted { .. }) => {
            let mut f = aws_facts(AccountChangeState::Unknown, url);
            f.reason = Some(AccountChangeUnknownReason::NotGranted);
            return Ok(f);
        }
        Err(err) => return Err(err),
    };
    let Some(document) = document else {
        return Ok(aws_facts(AccountChangeState::Undone, url));
    };
    let written = if read_aws_policy_document(Some(&document)).is_some() {
        read_whole_policy_documents(session, change)
            .await?
            .policy_documents
    } else {
        change.policy_documents.clone()
    };
    let reading = compare_inline_policy_document(&document, &written);
    let mut f = match reading {
        AccountChangePolicyDocument::Attack => aws_facts(AccountChangeState::StillThere, url),
        AccountChangePolicyDocument::Changed => aws_facts(AccountChangeState::Undone, url),
        AccountChangePolicyDocument::Earlier | AccountChangePolicyDocument::NotComparable => {
            let mut f = aws_facts(AccountChangeState::Unknown, url);
            f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
            f
        }
    };
    f.policy_document = Some(reading);
    Ok(f)
}

fn read_iam_trust(
    change: &AccountChange,
    trusts_now: Option<&Map<String, Value>>,
    outside_now: Vec<String>,
    providers_now: Vec<AwsTrustedIdentityProvider>,
    url: Option<String>,
) -> AccountChangeFacts {
    let cannot_tell = |trusted: Vec<String>, providers: Vec<AwsTrustedIdentityProvider>| {
        let mut f = aws_facts(AccountChangeState::Unknown, url.clone());
        f.reason = Some(AccountChangeUnknownReason::CannotTellWhich);
        f.trusted = trusted;
        f.providers = providers;
        f
    };
    let Some(trusts_now) = trusts_now else {
        return cannot_tell(Vec::new(), Vec::new());
    };
    let set: Vec<Option<Map<String, Value>>> = change
        .policy_documents
        .iter()
        .map(|p| read_aws_policy_document(Some(p)))
        .collect();
    if let Some(Some(latest)) = set.last() {
        if is_same_aws_policy(trusts_now, latest) {
            let mut f = aws_facts(AccountChangeState::StillThere, url);
            f.trusted = outside_now;
            f.providers = providers_now;
            return f;
        }
    }
    let is_whole = !set.is_empty() && set.iter().all(Option::is_some);
    if !is_whole {
        return cannot_tell(outside_now, providers_now);
    }
    let attack_policies: Vec<&Map<String, Value>> = set.iter().filter_map(Option::as_ref).collect();
    let mut attack_outside_set: HashSet<String> = HashSet::new();
    let mut attack_providers: HashSet<String> = HashSet::new();
    for policy in &attack_policies {
        for acc in get_aws_trusted_outside_accounts(policy, &change.cloud_account_id) {
            attack_outside_set.insert(acc);
        }
        for prov in get_aws_trusted_identity_providers(policy) {
            attack_providers.insert(get_aws_identity_provider_id(prov.kind, &prov.name));
        }
    }
    if attack_outside_set.is_empty() && attack_providers.is_empty() {
        return cannot_tell(outside_now, providers_now);
    }
    let still_trusted: Vec<String> = if outside_now.iter().any(|a| a == AWS_EVERY_ACCOUNT) {
        vec![AWS_EVERY_ACCOUNT.to_string()]
    } else {
        outside_now
            .into_iter()
            .filter(|a| attack_outside_set.contains(a))
            .collect()
    };
    let still_providers: Vec<AwsTrustedIdentityProvider> = providers_now
        .into_iter()
        .filter(|p| attack_providers.contains(&get_aws_identity_provider_id(p.kind, &p.name)))
        .collect();
    if still_trusted.is_empty() && still_providers.is_empty() {
        aws_facts(AccountChangeState::Undone, url)
    } else {
        cannot_tell(still_trusted, still_providers)
    }
}

// ============================================================================
// 5-Step AWS Connection Selection (`AwsAccountChanges.ts`)
// ============================================================================

#[derive(Debug, Clone)]
struct AwsReader {
    id: Uuid,
    settings: ConnectionSettings,
    is_access_key: bool,
    is_organization: bool,
    role_account_id: String,
    is_checking: bool,
}

fn role_account_id_of(settings: &ConnectionSettings) -> String {
    let role_arn = settings.config_text("roleArn");
    let parts: Vec<&str> = role_arn.split(':').collect();
    if parts.len() >= 5 && parts[0] == "arn" && parts[4].len() == 12 {
        parts[4].to_string()
    } else {
        String::new()
    }
}

async fn find_account_readers(
    pool: &PgPool,
    project_id: Uuid,
    account_ids: &[String],
) -> HashMap<String, HashSet<String>> {
    let mut found: HashMap<String, HashSet<String>> = HashMap::new();
    if account_ids.is_empty() {
        return found;
    }
    let rows = match sqlx::query(
        r#"SELECT "accountId", "cloudConnectionId"
           FROM "CloudAccount"
           WHERE "projectId" = $1
             AND "provider" = 'aws'
             AND "accountId" = ANY($2)
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(account_ids)
    .bind(CLOUD_ACCOUNTS_MAX)
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return found,
    };
    for row in rows {
        let acc: Option<String> = row.try_get("accountId").ok().flatten();
        let conn: Option<Uuid> = row.try_get("cloudConnectionId").ok().flatten();
        if let (Some(acc), Some(conn)) = (acc.filter(|s| !s.is_empty()), conn) {
            found.entry(acc).or_default().insert(conn.to_string());
        }
    }
    found
}

async fn find_readers(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Vec<AwsReader> {
    let rows = match sqlx::query(
        r#"SELECT "_id", "provider", "config", "secrets"
           FROM "CloudConnection"
           WHERE "projectId" = $1
             AND "provider" = 'aws'
             AND COALESCE("isEnabled", true) = true
             AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(AWS_ACCOUNT_CHANGE_CONNECTIONS_MAX)
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };

    let mut readers = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let provider: String = row
            .try_get::<Option<String>, _>("provider")
            .ok()
            .flatten()
            .unwrap_or_else(|| "aws".to_string());
        let config: Option<Value> = row.try_get("config").ok().flatten();
        let secrets_text: String = row
            .try_get::<Option<String>, _>("secrets")
            .ok()
            .flatten()
            .unwrap_or_default();
        let Ok(settings) = ConnectionSettings::from_row(
            project_id,
            id,
            &provider,
            config.as_ref(),
            &secrets_text,
            encryption_secret,
            previous_encryption_secret,
        ) else {
            continue;
        };
        let is_access_key = settings.config_text("authMethod") == "aws-access-key";
        let is_org = is_organization(&settings);
        let role_account_id = if is_access_key {
            String::new()
        } else {
            role_account_id_of(&settings)
        };
        let is_checking = is_cloud_connection_security_case_checks_on(
            settings.config.get(SECURITY_CASE_CHECKS_FIELD_KEY),
        );
        readers.push(AwsReader {
            id,
            settings,
            is_access_key,
            is_organization: is_org,
            role_account_id,
            is_checking,
        });
    }
    readers
}

/// Reads back every AWS change through the matching AWS `CloudConnection` (`AwsAccountChanges.read`).
pub async fn read_aws_account_changes(
    pool: &PgPool,
    clouds: Option<&Arc<Clouds>>,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
    project_id: Uuid,
    changes: &[AccountChange],
) -> Vec<AccountChangeAnswer> {
    let aws_changes: Vec<&AccountChange> = changes
        .iter()
        .filter(|c| c.provider == AccountChangeProvider::Aws)
        .collect();
    if aws_changes.is_empty() {
        return Vec::new();
    }
    let (Some(clouds), Some(enc_secret)) = (clouds, encryption_secret) else {
        return aws_changes
            .into_iter()
            .map(|change| AccountChangeAnswer {
                change: change.clone(),
                facts: None,
                error: None,
                has_connection: false,
                reader: None,
                connection_id: None,
            })
            .collect();
    };

    let readers = find_readers(pool, project_id, enc_secret, previous_encryption_secret).await;
    let account_ids: Vec<String> = {
        let mut set = HashSet::new();
        for c in &aws_changes {
            if !c.cloud_account_id.is_empty() {
                set.insert(c.cloud_account_id.clone());
            }
        }
        set.into_iter().collect()
    };
    let account_readers = if !readers.is_empty() {
        find_account_readers(pool, project_id, &account_ids).await
    } else {
        HashMap::new()
    };

    let mut sessions: HashMap<String, Option<Arc<AwsIamSession>>> = HashMap::new();
    let mut key_accounts: HashMap<Uuid, String> = HashMap::new();

    let mut answers = Vec::with_capacity(aws_changes.len());
    for change in aws_changes {
        let account_id = &change.cloud_account_id;
        if account_id.is_empty() {
            let has_conn = !readers.is_empty();
            answers.push(AccountChangeAnswer {
                change: change.clone(),
                facts: if has_conn {
                    let mut f = aws_facts(AccountChangeState::Unknown, None);
                    f.reason = Some(AccountChangeUnknownReason::NotNamed);
                    Some(f)
                } else {
                    None
                },
                error: None,
                has_connection: has_conn,
                reader: None,
                connection_id: None,
            });
            continue;
        }

        let acc_readers = account_readers.get(account_id.as_str());
        let is_events = |r: &AwsReader| r.id.to_string() == change.cloud_connection_id;
        let is_role_in = |r: &AwsReader| !is_events(r) && r.role_account_id == *account_id;
        let found: Vec<&AwsReader> = readers
            .iter()
            .filter(|r| {
                !is_events(r)
                    && !is_role_in(r)
                    && acc_readers.is_some_and(|s| s.contains(&r.id.to_string()))
            })
            .collect();
        let mut known: Vec<&AwsReader> = readers.iter().filter(|r| is_events(r)).collect();
        known.extend(readers.iter().filter(|r| is_role_in(r)));
        known.extend(found.iter().copied());
        let known_ids: HashSet<Uuid> = known.iter().map(|r| r.id).collect();
        let found_ids: HashSet<Uuid> = found.iter().map(|r| r.id).collect();
        let others: Vec<&AwsReader> = readers
            .iter()
            .filter(|r| {
                !known_ids.contains(&r.id)
                    && r.is_checking
                    && (r.is_organization || r.is_access_key)
            })
            .collect();
        let off: Vec<&AwsReader> = known.iter().copied().filter(|r| !r.is_checking).collect();

        let mut last_error: Option<String> = None;
        let mut answered: Option<AccountChangeAnswer> = None;

        for reader in known.into_iter().chain(others) {
            if !reader.is_checking {
                continue;
            }
            let is_known = known_ids.contains(&reader.id);
            if !is_known && reader.is_access_key {
                let key_acc = match key_accounts.get(&reader.id) {
                    Some(acc) => acc.clone(),
                    None => {
                        let resolved =
                            match AwsIamSession::open(Arc::clone(clouds), &reader.settings, "")
                                .await
                            {
                                Ok(sess) => {
                                    let region = sts_region(&reader.settings);
                                    caller_identity(clouds, &sess.keys, region)
                                        .await
                                        .map(|id| id.account)
                                        .unwrap_or_default()
                                }
                                Err(_) => String::new(),
                            };
                        key_accounts.insert(reader.id, resolved.clone());
                        resolved
                    }
                };
                if key_acc != *account_id {
                    continue;
                }
            }

            let is_member_account =
                (!is_known || found_ids.contains(&reader.id)) && reader.is_organization;
            let session_key = format!("{}|{account_id}", reader.id);
            let session = if let Some(cached) = sessions.get(&session_key) {
                cached.clone()
            } else {
                match AwsIamSession::open(Arc::clone(clouds), &reader.settings, account_id).await {
                    Ok(s) => {
                        let arc = Arc::new(s);
                        sessions.insert(session_key, Some(Arc::clone(&arc)));
                        Some(arc)
                    }
                    Err(err) => {
                        if is_member_account {
                            sessions.insert(session_key, None);
                            None
                        } else {
                            last_error = Some(err.message);
                            continue;
                        }
                    }
                }
            };

            let Some(session) = session else {
                continue;
            };
            match read_in_aws(&session, change).await {
                Ok(facts) => {
                    answered = Some(AccountChangeAnswer {
                        change: change.clone(),
                        facts: Some(facts),
                        error: None,
                        has_connection: true,
                        reader: Some(AccountChangeReader {
                            connection_id: reader.id.to_string(),
                            is_checking: true,
                        }),
                        connection_id: None,
                    });
                    break;
                }
                Err(err) => {
                    last_error = Some(err.message());
                }
            }
        }

        if let Some(ans) = answered {
            answers.push(ans);
        } else if let Some(err) = last_error {
            answers.push(AccountChangeAnswer {
                change: change.clone(),
                facts: None,
                error: Some(err),
                has_connection: true,
                reader: None,
                connection_id: None,
            });
        } else if let Some(first_off) = off.first() {
            let mut f = aws_facts(AccountChangeState::Unknown, None);
            f.reason = Some(AccountChangeUnknownReason::NotGranted);
            answers.push(AccountChangeAnswer {
                change: change.clone(),
                facts: Some(f),
                error: None,
                has_connection: true,
                reader: Some(AccountChangeReader {
                    connection_id: first_off.id.to_string(),
                    is_checking: false,
                }),
                connection_id: None,
            });
        } else {
            answers.push(AccountChangeAnswer {
                change: change.clone(),
                facts: None,
                error: None,
                has_connection: false,
                reader: None,
                connection_id: None,
            });
        }
    }

    answers
}
