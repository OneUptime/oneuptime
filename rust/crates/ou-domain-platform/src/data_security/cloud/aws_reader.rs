//! Amazon Web Services configuration and IAM access reader for Data Security (Node's
//! `Server/Utils/DataSecurity/Cloud/Aws/AwsDataSecurityReader.ts` at `9d77202ce4e`).

use super::super::access::{is_access_unused, level, AccessEntry};
use super::super::discovery::CloudStoreRead;
use super::super::kinds::kind;
use super::super::posture::tls_version_number;
use super::super::response::aws::is_aws_region;
use super::aws_iam::{
    build_iam_access_entries, read_authorization_details, read_credential_report,
    CredentialReportUse, IamAuthorization, IamIdentity, IamIdentityKind, IamStoreTarget,
    IAM_PAGE_SIZE, IAM_READ_STORE_KINDS, MAX_IAM_ENTRIES_PER_STORE, MAX_IAM_PAGES,
};
use super::aws_policy::{
    covers_any, describe_principal, has_restricting_condition, is_account_id, policy_values,
    read_principals, PolicyPrincipalKind,
};
use super::{
    add_posture_warning, fact_all_of, fact_any_of, fact_not, principal_type, set_fact,
    set_string_list, shorten, unique_in_order, unique_sorted, CloudDataSecurityReadResult,
    DEFAULT_MAX_DURATION_SECS, DEFAULT_MAX_REQUESTS, MAX_STORE_WARNINGS, MAX_WARNINGS,
};
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use ou_domain_core::cloud_costs::aws::list_organization_accounts;
use ou_domain_core::cloud_costs::records::{
    organization_limit_warning, ReadBudget, ReadError, CLOUD_MAX_ORGANIZATION_ACCOUNTS,
};
use ou_domain_core::cloud_savings::aws::{
    aws_refusal_cause_of, caller_identity, error_code, is_organization, send_aws_json,
    send_aws_query, send_aws_rest, sign_in, sts_region, AwsKeys, AwsRefusalCause, AwsRestAnswer,
};
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::xml::{read_child, read_tag, read_tags};
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Notify};

/// Commercial AWS Regions read when a connection names none (`AWS_DEFAULT_REGIONS`).
pub const AWS_DEFAULT_REGIONS: &[&str] = &[
    "us-east-1",
    "us-east-2",
    "us-west-1",
    "us-west-2",
    "ca-central-1",
    "sa-east-1",
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "eu-central-1",
    "eu-north-1",
    "ap-south-1",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-northeast-3",
    "ap-southeast-1",
    "ap-southeast-2",
];

/// Most S3 buckets read per account (`AWS_DATA_SECURITY_MAX_BUCKETS`).
pub const AWS_DATA_SECURITY_MAX_BUCKETS: usize = 1000;
/// Most items of one regional service read per Region (`AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION`).
pub const AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION: usize = 500;
/// Most manual snapshots read per Region and kind (`AWS_DATA_SECURITY_MAX_SNAPSHOTS_PER_REGION`).
pub const AWS_DATA_SECURITY_MAX_SNAPSHOTS_PER_REGION: usize = 200;
/// Attempts to wait for IAM's credential report (`CREDENTIAL_REPORT_ATTEMPTS`).
pub const CREDENTIAL_REPORT_ATTEMPTS: usize = 3;

const REGION_CONCURRENCY: usize = 4;
const BUCKET_CONCURRENCY: usize = 6;
const MAX_BUCKET_PAGES: usize = 10;
const MAX_PAGES: usize = 20;
const PAGE_SIZE: usize = 100;
const MAX_KMS_PAGES: usize = 10;
const OPENSEARCH_DESCRIBE_BATCH: usize = 5;
const CREDENTIAL_REPORT_WAIT_MS: u64 = 2000;

const RDS_VERSION: &str = "2014-10-31";
const REDSHIFT_VERSION: &str = "2012-12-01";
const ELASTICACHE_VERSION: &str = "2015-02-02";
const IAM_VERSION: &str = "2010-05-08";

const IAM_LISTING_FILTERS: &[&str] = &[
    "User",
    "Role",
    "Group",
    "LocalManagedPolicy",
    "AWSManagedPolicy",
];

const S3_NOT_SET_CODES: &[&str] = &[
    "NoSuchBucketPolicy",
    "NoSuchPublicAccessBlockConfiguration",
    "ServerSideEncryptionConfigurationNotFoundError",
    "NoSuchTagSet",
    "ReplicationConfigurationNotFoundError",
    "OwnershipControlsNotFoundError",
];

const S3_REDIRECT_CODES: &[&str] = &[
    "PermanentRedirect",
    "TemporaryRedirect",
    "AuthorizationHeaderMalformed",
    "IllegalLocationConstraintException",
];

const BUCKET_PARTS: &[(&str, &str)] = &[
    ("policyStatus", "s3:GetBucketPolicyStatus"),
    ("publicAccessBlock", "s3:GetBucketPublicAccessBlock"),
    ("acl", "s3:GetBucketAcl"),
    ("policy", "s3:GetBucketPolicy"),
    ("encryption", "s3:GetEncryptionConfiguration"),
    ("versioning", "s3:GetBucketVersioning"),
    ("logging", "s3:GetBucketLogging"),
    ("ownershipControls", "s3:GetBucketOwnershipControls"),
    ("replication", "s3:GetReplicationConfiguration"),
    ("tagging", "s3:GetBucketTagging"),
];

const ALL_USERS_SUFFIX: &str = "/global/AllUsers";
const AUTHENTICATED_USERS_SUFFIX: &str = "/global/AuthenticatedUsers";
const LOG_DELIVERY_SUFFIX: &str = "/s3/LogDelivery";

/// Options controlling one AWS Data Security configuration read.
#[derive(Debug)]
pub struct AwsDataSecurityReadOptions<'a> {
    /// Connected AWS accounts for this OneUptime project (not counted external).
    pub connected_account_ids: Vec<String>,
    /// Optional subset of organization member accounts to read (`#12625`).
    pub account_ids: Option<Vec<String>>,
    /// Explicit Regions override; defaults to connection's configured regions or `AWS_DEFAULT_REGIONS`.
    pub regions: Option<Vec<String>>,
    /// Clock timestamp for `readAt` and unused-access cutoffs.
    pub now: DateTime<Utc>,
    /// Shared request/time budget (also tracks `requestsMade`).
    pub budget: Option<&'a ReadBudget>,
    /// Optional override for credential report poll sleep (0 ms in tests).
    pub credential_report_wait_ms: Option<u64>,
}

/// The accounts a scoped AWS read covers (`getAwsReadAccountScope`, `#12625`):
/// valid 12-digit AWS account ids, sorted and deduplicated, only for an organization connection.
pub fn get_aws_read_account_scope(
    settings: &ConnectionSettings,
    account_ids: Option<&[String]>,
) -> Option<Vec<String>> {
    if !is_organization(settings) {
        return None;
    }
    let ids = account_ids?;
    let scope: Vec<String> = unique_sorted(
        ids.iter()
            .map(|id| id.trim().to_string())
            .filter(|id| is_account_id(id)),
    );
    (!scope.is_empty()).then_some(scope)
}

#[derive(Debug, Clone)]
enum CallErr {
    Cloud(CloudError),
    BudgetSpent,
}

impl CallErr {
    fn is_authentication(&self) -> bool {
        matches!(
            self,
            Self::Cloud(CloudError {
                kind: FailureKind::Authentication,
                ..
            })
        )
    }

    fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::Cloud(CloudError {
                kind: FailureKind::Permission,
                ..
            })
        )
    }

    fn refusal_cause(&self) -> AwsRefusalCause {
        match self {
            Self::Cloud(err) if err.kind == FailureKind::Permission => {
                aws_refusal_cause_of(&err.body)
            }
            _ => AwsRefusalCause::Unknown,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Cloud(err) => shorten(&err.message),
            Self::BudgetSpent => "The read reached its limit of requests or time.".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnreadWhy {
    Refused,
    Failed,
    Budget,
}

#[derive(Debug, Clone)]
struct Unread {
    why: UnreadWhy,
    message: String,
}

type Answer<T> = Result<T, Unread>;

#[derive(Default)]
struct NotesState {
    budget_spent: bool,
    incomplete: bool,
    refused: BTreeSet<String>,
    failed: BTreeMap<String, (usize, String)>,
    lines: Vec<String>,
    refused_for_account: HashMap<String, CallErr>,
    first_asks: HashMap<String, Arc<Notify>>,
    answered: HashSet<String>,
}

/// Tracks account-level warnings and caches `NoIdentityPolicyAllows` refusals (`#10427`).
struct AccountNotes {
    subject: &'static str,
    state: Mutex<NotesState>,
}

impl AccountNotes {
    fn new(subject: &'static str) -> Self {
        Self {
            subject,
            state: Mutex::new(NotesState::default()),
        }
    }

    async fn ask<T, F, Fut>(&self, action: &str, call: F) -> Result<T, CallErr>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, CallErr>>,
    {
        loop {
            let wait_notify = {
                let mut guard = self.state.lock().await;
                if let Some(err) = guard.refused_for_account.get(action) {
                    return Err(err.clone());
                }
                if guard.answered.contains(action) {
                    drop(guard);
                    return call().await;
                }
                if let Some(existing) = guard.first_asks.get(action) {
                    Some(Arc::clone(existing))
                } else {
                    let notify = Arc::new(Notify::new());
                    guard.first_asks.insert(action.to_string(), notify);
                    None
                }
            };
            if let Some(notify) = wait_notify {
                notify.notified().await;
                continue;
            }
            break;
        }

        let outcome = call().await;
        let notify = {
            let mut guard = self.state.lock().await;
            match &outcome {
                Ok(_) => {
                    guard.answered.insert(action.to_string());
                }
                Err(err) => {
                    if err.refusal_cause() == AwsRefusalCause::NoIdentityPolicyAllows {
                        guard
                            .refused_for_account
                            .insert(action.to_string(), err.clone());
                    } else {
                        guard.answered.insert(action.to_string());
                    }
                }
            }
            guard.first_asks.remove(action)
        };
        if let Some(notify) = notify {
            notify.notify_waiters();
        }
        outcome
    }

    async fn unread(
        &self,
        action: &str,
        error: &CallErr,
        tolerate_authentication: bool,
    ) -> Result<Unread, CallErr> {
        if matches!(error, CallErr::BudgetSpent) {
            let mut guard = self.state.lock().await;
            guard.budget_spent = true;
            return Ok(Unread {
                why: UnreadWhy::Budget,
                message: error.message(),
            });
        }
        if error.is_authentication() && !tolerate_authentication {
            return Err(error.clone());
        }
        if error.is_refusal() {
            let mut guard = self.state.lock().await;
            guard.refused.insert(action.to_string());
            return Ok(Unread {
                why: UnreadWhy::Refused,
                message: error.message(),
            });
        }
        let message = error.message();
        let mut guard = self.state.lock().await;
        let entry = guard
            .failed
            .entry(action.to_string())
            .or_insert_with(|| (0, message.clone()));
        entry.0 += 1;
        Ok(Unread {
            why: UnreadWhy::Failed,
            message,
        })
    }

    async fn note(&self, line: String) {
        let mut guard = self.state.lock().await;
        if !guard.lines.contains(&line) {
            guard.lines.push(line);
        }
    }

    async fn mark_incomplete(&self) {
        let mut guard = self.state.lock().await;
        guard.incomplete = true;
    }

    async fn mark_budget_spent(&self) {
        let mut guard = self.state.lock().await;
        guard.budget_spent = true;
    }

    fn describe(&self, unread: &Unread, action: &str) -> String {
        match unread.why {
            UnreadWhy::Refused => format!("{} may not call {action}.", self.subject),
            UnreadWhy::Budget => format!("The read reached its limit before {action} was read."),
            UnreadWhy::Failed => format!("Could not read {action}: {}", unread.message),
        }
    }

    async fn finish(&self) -> (Vec<String>, bool) {
        let guard = self.state.lock().await;
        let mut warnings = guard.lines.clone();
        for action in &guard.refused {
            warnings.push(format!(
                "{} may not call {action}. Run the data security setup command again to allow it.",
                self.subject
            ));
        }
        for (action, (count, message)) in &guard.failed {
            if *count > 1 {
                warnings.push(format!(
                    "Could not read {action} ({count} times): {message}"
                ));
            } else {
                warnings.push(format!("Could not read {action}: {message}"));
            }
        }
        if guard.budget_spent {
            warnings.push(
                "The read reached its limit for this run before every data store was read."
                    .to_string(),
            );
        }
        (warnings, !guard.incomplete && !guard.budget_spent)
    }
}

struct AccountContext<'a> {
    clouds: &'a Clouds,
    account_id: String,
    partition: &'static str,
    home_region: String,
    read_at: String,
    now: DateTime<Utc>,
    credentials: AwsKeys,
    budget: &'a ReadBudget,
    internal: HashSet<String>,
    regions: Vec<String>,
    regions_named: bool,
    notes: AccountNotes,
    managed_keys: Mutex<HashMap<String, Option<HashSet<String>>>>,
    reached: Mutex<HashSet<String>>,
    credential_report_wait_ms: u64,
}

impl<'a> AccountContext<'a> {
    async fn attempt<T, F, Fut>(&self, action: &str, call: F) -> Result<Answer<T>, CallErr>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, CallErr>>,
    {
        match self.notes.ask(action, call).await {
            Ok(value) => Ok(Ok(value)),
            Err(err) => Ok(Err(self.notes.unread(action, &err, false).await?)),
        }
    }

    async fn query_call(
        &self,
        region: &str,
        service: &str,
        fields: &[(&str, String)],
        step: &str,
    ) -> Result<String, CallErr> {
        if !self.budget.take() {
            return Err(CallErr::BudgetSpent);
        }
        let text = send_aws_query(
            self.clouds,
            &self.credentials,
            service,
            region,
            None,
            fields,
            step,
            true,
        )
        .await
        .map_err(CallErr::Cloud)?;
        self.reached.lock().await.insert(region.to_string());
        Ok(text)
    }

    async fn json_call(
        &self,
        region: &str,
        service: &str,
        target: &str,
        json_version: &str,
        body: &Value,
        step: &str,
    ) -> Result<Value, CallErr> {
        if !self.budget.take() {
            return Err(CallErr::BudgetSpent);
        }
        let val = send_aws_json(
            self.clouds,
            &self.credentials,
            service,
            region,
            None,
            target,
            json_version,
            body,
            step,
            true,
        )
        .await
        .map_err(CallErr::Cloud)?;
        self.reached.lock().await.insert(region.to_string());
        Ok(val)
    }

    #[allow(clippy::too_many_arguments)]
    async fn rest_call(
        &self,
        region: &str,
        service: &str,
        url_override: Option<&str>,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        headers: &[(&str, &str)],
        body: &[u8],
        step: &str,
        safe_to_repeat: bool,
    ) -> Result<AwsRestAnswer, CallErr> {
        if !self.budget.take() {
            return Err(CallErr::BudgetSpent);
        }
        let ans = send_aws_rest(
            self.clouds,
            &self.credentials,
            service,
            region,
            url_override,
            method,
            path,
            query,
            headers,
            body,
            step,
            None,
            safe_to_repeat,
        )
        .await
        .map_err(CallErr::Cloud)?;
        self.reached.lock().await.insert(region.to_string());
        Ok(ans)
    }

    async fn iam_call(
        &self,
        fields: &[(&str, String)],
        step: &str,
        safe_to_repeat: bool,
    ) -> Result<String, CallErr> {
        if !self.budget.take() {
            return Err(CallErr::BudgetSpent);
        }
        let iam_region = iam_signing_region(self.partition);
        let url = self.clouds.endpoints.aws_iam(&self.home_region);
        let mut all_fields = fields.to_vec();
        all_fields.push(("Version", IAM_VERSION.to_string()));
        send_aws_query(
            self.clouds,
            &self.credentials,
            "iam",
            iam_region,
            Some(&url),
            &all_fields,
            step,
            safe_to_repeat,
        )
        .await
        .map_err(CallErr::Cloud)
    }
}

fn aws_partition(region: &str) -> &'static str {
    let lower = region.to_lowercase();
    if lower.starts_with("us-gov-") {
        "aws-us-gov"
    } else if lower.starts_with("cn-") {
        "aws-cn"
    } else {
        "aws"
    }
}

fn iam_signing_region(partition: &str) -> &'static str {
    match partition {
        "aws-us-gov" => "us-gov-west-1",
        "aws-cn" => "cn-north-1",
        _ => "us-east-1",
    }
}

#[allow(clippy::too_many_arguments)]
async fn describe_pages(
    ctx: &AccountContext<'_>,
    region: &str,
    service: &str,
    version: &str,
    action: &str,
    iam_action: &str,
    item_tag: &str,
    step: &str,
    extra_params: &[(&str, &str)],
    max_items: usize,
) -> Result<Answer<(Vec<String>, bool)>, CallErr> {
    ctx.attempt(iam_action, || async {
        let mut items = Vec::new();
        let mut marker = String::new();
        for _ in 0..MAX_PAGES {
            let mut fields: Vec<(&str, String)> = vec![
                ("Action", action.to_string()),
                ("Version", version.to_string()),
                ("MaxRecords", PAGE_SIZE.to_string()),
            ];
            for (k, v) in extra_params {
                fields.push((k, (*v).to_string()));
            }
            if !marker.is_empty() {
                fields.push(("Marker", marker.clone()));
            }
            let text = ctx.query_call(region, service, &fields, step).await?;
            items.extend(read_tags(&text, item_tag));
            let next = read_tag(&text, "Marker");
            if next.is_empty() || next == marker {
                let complete = items.len() <= max_items;
                items.truncate(max_items);
                return Ok((items, complete));
            }
            if items.len() >= max_items {
                items.truncate(max_items);
                return Ok((items, false));
            }
            marker = next;
        }
        items.truncate(max_items);
        Ok((items, false))
    })
    .await
}

fn new_store(
    ctx: &AccountContext<'_>,
    store_kind: &'static str,
    name: String,
    provider_resource_id: String,
    region: Option<String>,
) -> CloudStoreRead {
    let mut posture = Map::new();
    posture.insert("readAt".to_string(), Value::String(ctx.read_at.clone()));
    CloudStoreRead {
        kind: store_kind,
        provider_resource_id,
        name,
        account_number: ctx.account_id.clone(),
        region,
        tags: Map::new(),
        posture,
        access: Vec::new(),
        size_in_bytes: None,
        object_count: None,
        last_activity_at: None,
    }
}

fn add_store_warning(store: &mut CloudStoreRead, line: String) {
    add_posture_warning(&mut store.posture, line, Some(MAX_STORE_WARNINGS));
}

fn add_access(store: &mut CloudStoreRead, entry: AccessEntry) {
    let key = entry.key();
    if !store.access.iter().any(|existing| existing.key() == key) {
        store.access.push(entry);
    }
}

fn public_entry(granted_via: String, access_level: &'static str, principal: &str) -> AccessEntry {
    AccessEntry {
        principal: principal.to_string(),
        principal_name: Some("Everyone".to_string()),
        principal_type: principal_type::PUBLIC.to_string(),
        access_level: access_level.to_string(),
        granted_via,
        is_external: true,
        is_public: true,
        last_used_at: None,
        is_unused: false,
    }
}

fn xml_field(block: &str, tag: &str) -> String {
    read_child(block, tag)
}

fn xml_first(xml: &str, tag: &str) -> String {
    read_tag(xml, tag)
}

fn read_flag(text: &str) -> Option<bool> {
    match text.trim().to_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn read_number(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn json_flag(val: Option<&Value>) -> Option<bool> {
    val.and_then(Value::as_bool)
}

fn json_number(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64).filter(|v| v.is_finite())
}

fn json_text(val: Option<&Value>) -> String {
    val.and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn read_xml_tag_set(xml: &str) -> Map<String, Value> {
    let mut tags = Map::new();
    for tag in read_tags(xml, "Tag") {
        let key = xml_field(&tag, "Key");
        if !key.is_empty() {
            tags.insert(key, Value::String(xml_field(&tag, "Value")));
        }
    }
    tags
}

fn read_json_tag_set(val: Option<&Value>) -> Map<String, Value> {
    let mut tags = Map::new();
    if let Some(items) = val.and_then(Value::as_array) {
        for raw in items {
            if let Some(obj) = raw.as_object() {
                let key = json_text(obj.get("Key"));
                if !key.is_empty() {
                    tags.insert(key, Value::String(json_text(obj.get("Value"))));
                }
            }
        }
    }
    tags
}

fn arn_of(ctx: &AccountContext<'_>, service: &str, region: &str, resource: &str) -> String {
    format!(
        "arn:{}:{}:{}:{}:{}",
        ctx.partition, service, region, ctx.account_id, resource
    )
}

fn arn_region(arn: &str) -> &str {
    let parts: Vec<&str> = arn.split(':').collect();
    if parts.first() == Some(&"arn") && parts.len() > 4 {
        parts[3]
    } else {
        ""
    }
}

fn other_regions(region: &str, arns: &[String]) -> Vec<String> {
    unique_sorted(
        arns.iter()
            .map(|arn| arn_region(arn))
            .filter(|other| !other.is_empty() && *other != region && is_aws_region(other))
            .map(str::to_string),
    )
}

fn set_opt_number(posture: &mut Map<String, Value>, key: &str, val: Option<f64>) {
    match val {
        Some(n) if n.fract() == 0.0 && n.abs() < 1e15 => {
            posture.insert(key.to_string(), json!(n as i64));
        }
        Some(n) => {
            posture.insert(key.to_string(), json!(n));
        }
        None => {
            posture.insert(key.to_string(), Value::Null);
        }
    }
}

// ---------------------------------------------------------------------
// KMS: AWS-managed key ids per Region
// ---------------------------------------------------------------------

async fn get_aws_managed_key_ids(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Option<HashSet<String>> {
    {
        let guard = ctx.managed_keys.lock().await;
        if let Some(cached) = guard.get(region) {
            return cached.clone();
        }
    }

    let mut ids = HashSet::new();
    let mut marker = String::new();
    let mut result: Option<HashSet<String>> = None;

    for _ in 0..MAX_KMS_PAGES {
        let mut body = json!({ "Limit": 100 });
        if !marker.is_empty() {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("Marker".to_string(), Value::String(marker.clone()));
            }
        }
        let ans = ctx
            .notes
            .ask("kms:ListAliases", || async {
                ctx.json_call(
                    region,
                    "kms",
                    "TrentService.ListAliases",
                    "1.1",
                    &body,
                    "key alias list request",
                )
                .await
            })
            .await;

        match ans {
            Ok(answer) => {
                if let Some(aliases) = answer.get("Aliases").and_then(Value::as_array) {
                    for raw in aliases {
                        if let Some(alias) = raw.as_object() {
                            let target = json_text(alias.get("TargetKeyId"));
                            if json_text(alias.get("AliasName")).starts_with("alias/aws/")
                                && !target.is_empty()
                            {
                                ids.insert(target);
                            }
                        }
                    }
                }
                let next = json_text(answer.get("NextMarker"));
                let truncated = answer.get("Truncated").and_then(Value::as_bool) == Some(true);
                if !truncated || next.is_empty() || next == marker {
                    result = Some(ids);
                    break;
                }
                marker = next;
            }
            Err(err) => {
                let _ = ctx.notes.unread("kms:ListAliases", &err, true).await;
                result = None;
                break;
            }
        }
    }

    ctx.managed_keys
        .lock()
        .await
        .insert(region.to_string(), result.clone());
    result
}

fn key_id_of(reference: &str) -> &str {
    if let Some(idx) = reference.find(":key/") {
        &reference[idx + 5..]
    } else if let Some(rest) = reference.strip_prefix("key/") {
        rest
    } else {
        reference
    }
}

async fn is_customer_managed_key(
    ctx: &AccountContext<'_>,
    region: &str,
    reference: &str,
) -> Option<bool> {
    let key = reference.trim();
    if key.is_empty() || key.contains("alias/aws/") {
        return Some(false);
    }
    let mut key_region = region.to_string();
    if key.starts_with("arn:") {
        let parts: Vec<&str> = key.split(':').collect();
        let account = parts.get(4).copied().unwrap_or("");
        if !account.is_empty() && account != ctx.account_id {
            return Some(true);
        }
        if let Some(r) = parts.get(3).copied() {
            if is_aws_region(r) {
                key_region = r.to_string();
            }
        }
    }
    let managed = get_aws_managed_key_ids(ctx, &key_region).await?;
    Some(!managed.contains(key_id_of(key)))
}

async fn customer_key_fact(
    ctx: &AccountContext<'_>,
    region: &str,
    encrypted: Option<bool>,
    reference: &str,
) -> Option<bool> {
    if encrypted == Some(false) {
        return Some(false);
    }
    if reference.trim().is_empty() {
        return if encrypted == Some(true) {
            Some(false)
        } else {
            None
        };
    }
    is_customer_managed_key(ctx, region, reference).await
}

// ---------------------------------------------------------------------
// Resource policy analysis (S3 buckets, OpenSearch domains)
// ---------------------------------------------------------------------

struct PolicyActions {
    read: &'static [&'static str],
    write: &'static [&'static str],
    admin: &'static [&'static str],
}

const S3_POLICY_ACTIONS: PolicyActions = PolicyActions {
    read: &["s3:GetObject", "s3:ListBucket"],
    write: &["s3:PutObject", "s3:DeleteObject"],
    admin: &["s3:PutBucketPolicy", "s3:PutBucketAcl", "s3:DeleteBucket"],
};

const OPENSEARCH_POLICY_ACTIONS: PolicyActions = PolicyActions {
    read: &["es:ESHttpGet", "es:ESHttpHead", "es:ESHttpPost"],
    write: &[
        "es:ESHttpPut",
        "es:ESHttpPost",
        "es:ESHttpDelete",
        "es:ESHttpPatch",
    ],
    admin: &["es:UpdateDomainConfig", "es:DeleteDomain"],
};

#[derive(Debug, Clone)]
struct PolicyGrant {
    principal: String,
    principal_name: Option<String>,
    principal_type: &'static str,
    account_id: String,
    is_public: bool,
    is_external: bool,
    access_level: &'static str,
}

#[derive(Debug, Clone, Default)]
struct PolicyAnalysis {
    grants: Vec<PolicyGrant>,
    public_read: bool,
    public_write: bool,
    public_reason: String,
    secure_transport_denied: bool,
    minimum_tls_version: String,
}

fn analyze_policy(
    text: &str,
    actions_def: &PolicyActions,
    what: &str,
    is_external_account: impl Fn(&str) -> bool,
    owner_canonical_id: Option<&str>,
) -> Option<PolicyAnalysis> {
    let doc: Value = serde_json::from_str(text).ok()?;
    let obj = doc.as_object()?;
    let raw_statements = obj.get("Statement");
    let statements: Vec<&Map<String, Value>> = match raw_statements {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_object().filter(|m| !m.is_empty()))
            .collect(),
        Some(Value::Object(map)) if !map.is_empty() => vec![map],
        _ => Vec::new(),
    };

    let mut analysis = PolicyAnalysis::default();
    let mut tls_versions: Vec<String> = Vec::new();
    let empty_map = Map::new();

    for stmt in statements {
        let effect = json_text(stmt.get("Effect")).to_lowercase();
        let conditions = stmt
            .get("Condition")
            .and_then(Value::as_object)
            .unwrap_or(&empty_map);

        if effect == "deny" {
            for (operator, raw_block) in conditions {
                let op = operator.to_lowercase();
                let Some(block) = raw_block.as_object() else {
                    continue;
                };
                for (key, raw_val) in block {
                    let name = key.to_lowercase();
                    let values = policy_values(Some(raw_val));
                    if (op == "bool" || op == "boolifexists")
                        && name == "aws:securetransport"
                        && values.iter().any(|v| v.eq_ignore_ascii_case("false"))
                    {
                        analysis.secure_transport_denied = true;
                    }
                    if (op == "numericlessthan" || op == "numericlessthanifexists")
                        && name == "s3:tlsversion"
                    {
                        tls_versions.extend(values);
                    }
                }
            }
            continue;
        }
        if effect != "allow" {
            continue;
        }

        let actions = policy_values(stmt.get("Action"));
        let not_actions = policy_values(stmt.get("NotAction"));
        let reads = covers_any(&actions, &not_actions, actions_def.read);
        let writes = covers_any(&actions, &not_actions, actions_def.write);
        let controls = covers_any(&actions, &not_actions, actions_def.admin);
        if !reads && !writes && !controls {
            continue;
        }
        let access_level = if controls {
            level::ADMIN
        } else if writes {
            level::WRITE
        } else {
            level::READ
        };
        let restricted = has_restricting_condition(conditions);

        for principal in read_principals(stmt) {
            if principal.kind == PolicyPrincipalKind::Public {
                if restricted {
                    continue;
                }
                if reads {
                    analysis.public_read = true;
                }
                if writes || controls {
                    analysis.public_write = true;
                }
                if analysis.public_reason.is_empty() {
                    let named = if !actions.is_empty() {
                        actions
                            .iter()
                            .take(3)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    } else {
                        format!(
                            "every action but {}",
                            not_actions
                                .iter()
                                .take(3)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    };
                    analysis.public_reason =
                        format!("{what} lets everyone (Principal \"*\") call {named}");
                }
                analysis.grants.push(PolicyGrant {
                    principal: "*".to_string(),
                    principal_name: Some("Everyone".to_string()),
                    principal_type: principal_type::PUBLIC,
                    account_id: String::new(),
                    is_public: true,
                    is_external: true,
                    access_level,
                });
                continue;
            }
            let described = describe_principal(&principal);
            let is_external = if !described.account_id.is_empty() {
                is_external_account(&described.account_id)
            } else if principal.kind == PolicyPrincipalKind::CanonicalUser {
                principal.value != owner_canonical_id.unwrap_or("")
            } else {
                false
            };
            analysis.grants.push(PolicyGrant {
                principal: described.principal,
                principal_name: described.principal_name,
                principal_type: described.principal_type,
                account_id: described.account_id,
                is_public: false,
                is_external,
                access_level,
            });
        }
    }

    if let Some(best) = tls_versions.into_iter().reduce(|highest, ver| {
        if tls_version_number(&ver) > tls_version_number(&highest) {
            ver
        } else {
            highest
        }
    }) {
        analysis.minimum_tls_version = best;
    }

    Some(analysis)
}

fn external_principals(grants: &[PolicyGrant]) -> Vec<String> {
    grants
        .iter()
        .filter(|g| !g.is_public && g.is_external)
        .map(|g| {
            if !g.account_id.is_empty() {
                g.account_id.clone()
            } else {
                g.principal.clone()
            }
        })
        .collect()
}

fn grant_entry(grant: &PolicyGrant, granted_via: &str) -> AccessEntry {
    AccessEntry {
        principal: grant.principal.clone(),
        principal_name: grant.principal_name.clone(),
        principal_type: grant.principal_type.to_string(),
        access_level: grant.access_level.to_string(),
        granted_via: granted_via.to_string(),
        is_external: grant.is_external,
        is_public: grant.is_public,
        last_used_at: None,
        is_unused: false,
    }
}

// ---------------------------------------------------------------------
// S3
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
struct BucketTarget {
    name: String,
    region: String,
}

enum BucketPart {
    Set(String),
    Unset,
    Unknown(Unread, Option<CallErr>),
}

#[derive(Debug, Clone, Copy)]
struct PublicAccessBlock {
    block_public_acls: Option<bool>,
    ignore_public_acls: Option<bool>,
    block_public_policy: Option<bool>,
    restrict_public_buckets: Option<bool>,
}

const UNKNOWN_BLOCK: PublicAccessBlock = PublicAccessBlock {
    block_public_acls: None,
    ignore_public_acls: None,
    block_public_policy: None,
    restrict_public_buckets: None,
};

const NO_BLOCK: PublicAccessBlock = PublicAccessBlock {
    block_public_acls: Some(false),
    ignore_public_acls: Some(false),
    block_public_policy: Some(false),
    restrict_public_buckets: Some(false),
};

fn read_public_access_block(xml: &str) -> PublicAccessBlock {
    let setting = |tag: &str| Some(read_flag(&xml_first(xml, tag)) == Some(true));
    PublicAccessBlock {
        block_public_acls: setting("BlockPublicAcls"),
        ignore_public_acls: setting("IgnorePublicAcls"),
        block_public_policy: setting("BlockPublicPolicy"),
        restrict_public_buckets: setting("RestrictPublicBuckets"),
    }
}

fn is_fully_blocked(block: PublicAccessBlock) -> Option<bool> {
    fact_all_of(&[
        block.block_public_acls,
        block.ignore_public_acls,
        block.block_public_policy,
        block.restrict_public_buckets,
    ])
}

fn region_of_redirect(err: &CallErr) -> String {
    let CallErr::Cloud(cloud_err) = err else {
        return String::new();
    };
    let code = error_code(&cloud_err.body);
    if !S3_REDIRECT_CODES.contains(&code.as_str()) {
        return String::new();
    }
    let named = xml_first(&cloud_err.body, "Region").to_lowercase();
    if is_aws_region(&named) {
        return named;
    }
    let endpoint = xml_first(&cloud_err.body, "Endpoint").to_lowercase();
    let labels: Vec<&str> = endpoint.split('.').collect();
    for (idx, &label) in labels.iter().enumerate() {
        if label == "s3" {
            let next = labels.get(idx + 1).copied().unwrap_or("");
            if is_aws_region(next) {
                return next.to_string();
            }
            if next == "amazonaws" {
                return "us-east-1".to_string();
            }
        }
        if let Some(rest) = label.strip_prefix("s3-") {
            if is_aws_region(rest) {
                return rest.to_string();
            }
        }
    }
    String::new()
}

async fn read_bucket_part(
    ctx: &AccountContext<'_>,
    bucket: &mut BucketTarget,
    subresource: &str,
    action: &str,
) -> Result<BucketPart, CallErr> {
    for redirects in 0..2 {
        let region_snapshot = bucket.region.clone();
        let path = format!("/{}", bucket.name);
        let step = format!("bucket {subresource} request");
        let res = ctx
            .notes
            .ask(action, || async {
                ctx.rest_call(
                    &region_snapshot,
                    "s3",
                    None,
                    Method::GET,
                    &path,
                    &[(subresource, "")],
                    &[],
                    &[],
                    &step,
                    true,
                )
                .await
            })
            .await;

        match res {
            Ok(ans) => return Ok(BucketPart::Set(ans.text())),
            Err(err) => {
                if let CallErr::Cloud(ref ce) = err {
                    let code = error_code(&ce.body);
                    if S3_NOT_SET_CODES.contains(&code.as_str()) {
                        return Ok(BucketPart::Unset);
                    }
                }
                if redirects == 0 {
                    let moved = region_of_redirect(&err);
                    if !moved.is_empty() && moved != bucket.region {
                        bucket.region = moved;
                        continue;
                    }
                }
                let tolerate_auth = bucket.region != ctx.home_region;
                let unread = ctx.notes.unread(action, &err, tolerate_auth).await?;
                return Ok(BucketPart::Unknown(unread, Some(err)));
            }
        }
    }
    Ok(BucketPart::Unset)
}

async fn list_buckets(
    ctx: &AccountContext<'_>,
) -> Result<Answer<(Vec<BucketTarget>, bool)>, CallErr> {
    ctx.attempt("s3:ListAllMyBuckets", || async {
        let mut buckets = Vec::new();
        let mut token = String::new();
        for _ in 0..MAX_BUCKET_PAGES {
            let mut query: Vec<(&str, &str)> = vec![("max-buckets", "1000")];
            if !token.is_empty() {
                query.push(("continuation-token", token.as_str()));
            }
            let ans = ctx
                .rest_call(
                    &ctx.home_region,
                    "s3",
                    None,
                    Method::GET,
                    "/",
                    &query,
                    &[],
                    &[],
                    "bucket list request",
                    true,
                )
                .await?;
            let body = ans.text();
            for item in read_tags(&body, "Bucket") {
                let name = xml_field(&item, "Name");
                let region = xml_field(&item, "BucketRegion").to_lowercase();
                if !name.is_empty() {
                    buckets.push(BucketTarget {
                        name,
                        region: if is_aws_region(&region) {
                            region
                        } else {
                            String::new()
                        },
                    });
                }
            }
            let next = xml_first(&body, "ContinuationToken");
            if next.is_empty() || next == token {
                return Ok((buckets, true));
            }
            token = next;
        }
        Ok((buckets, false))
    })
    .await
}

async fn locate_bucket(ctx: &AccountContext<'_>, name: &str) -> Result<String, CallErr> {
    let mut target = BucketTarget {
        name: name.to_string(),
        region: ctx.home_region.clone(),
    };
    let part = read_bucket_part(ctx, &mut target, "location", "s3:GetBucketLocation").await?;
    let BucketPart::Set(text) = part else {
        return Ok(ctx.home_region.clone());
    };
    let constraint = xml_first(&text, "LocationConstraint");
    if constraint.is_empty() {
        return Ok("us-east-1".to_string());
    }
    if constraint == "EU" {
        return Ok("eu-west-1".to_string());
    }
    let lowered = constraint.to_lowercase();
    if is_aws_region(&lowered) {
        Ok(lowered)
    } else {
        Ok(ctx.home_region.clone())
    }
}

async fn read_account_public_access_block(
    ctx: &AccountContext<'_>,
) -> Result<PublicAccessBlock, CallErr> {
    if !is_account_id(&ctx.account_id) {
        return Ok(UNKNOWN_BLOCK);
    }
    let url = ctx
        .clouds
        .endpoints
        .aws_s3_control(&ctx.account_id, &ctx.home_region);
    let res = ctx
        .notes
        .ask("s3:GetAccountPublicAccessBlock", || async {
            ctx.rest_call(
                &ctx.home_region,
                "s3",
                Some(&url),
                Method::GET,
                "/v20180820/configuration/publicAccessBlock",
                &[],
                &[("x-amz-account-id", &ctx.account_id)],
                &[],
                "account public access block request",
                true,
            )
            .await
        })
        .await;
    match res {
        Ok(ans) => Ok(read_public_access_block(&ans.text())),
        Err(err) => {
            if let CallErr::Cloud(ref ce) = err {
                if error_code(&ce.body) == "NoSuchPublicAccessBlockConfiguration" {
                    return Ok(NO_BLOCK);
                }
            }
            let _ = ctx
                .notes
                .unread("s3:GetAccountPublicAccessBlock", &err, false)
                .await?;
            Ok(UNKNOWN_BLOCK)
        }
    }
}

struct AclAnalysis {
    owner_id: String,
    public_read: bool,
    public_write: bool,
    public_reason: String,
    entries: Vec<AccessEntry>,
    external: Vec<String>,
}

fn analyze_acl(xml: &str) -> AclAnalysis {
    let owner_id = xml_first(&xml_first(xml, "Owner"), "ID");
    let mut analysis = AclAnalysis {
        owner_id: owner_id.clone(),
        public_read: false,
        public_write: false,
        public_reason: String::new(),
        entries: Vec::new(),
        external: Vec::new(),
    };
    for grant in read_tags(xml, "Grant") {
        let grantee = xml_first(&grant, "Grantee");
        let permission = xml_first(&grant, "Permission").to_uppercase();
        let uri = xml_first(&grantee, "URI");
        let reads = permission == "READ" || permission == "FULL_CONTROL";
        let writes =
            permission == "WRITE" || permission == "WRITE_ACP" || permission == "FULL_CONTROL";
        let access_level = if permission == "FULL_CONTROL" || permission == "WRITE_ACP" {
            level::ADMIN
        } else if permission == "WRITE" {
            level::WRITE
        } else {
            level::READ
        };

        if uri.ends_with(ALL_USERS_SUFFIX) || uri.ends_with(AUTHENTICATED_USERS_SUFFIX) {
            if !reads && !writes {
                continue;
            }
            let everyone = uri.ends_with(ALL_USERS_SUFFIX);
            if reads {
                analysis.public_read = true;
            }
            if writes {
                analysis.public_write = true;
            }
            if analysis.public_reason.is_empty() {
                analysis.public_reason = format!(
                    "The ACL grants {permission} to {}",
                    if everyone {
                        "everyone (AllUsers)"
                    } else {
                        "any AWS account (AuthenticatedUsers)"
                    }
                );
            }
            analysis.entries.push(public_entry(
                "ACL".to_string(),
                access_level,
                if everyone {
                    "AllUsers"
                } else {
                    "AuthenticatedUsers"
                },
            ));
            continue;
        }
        if uri.ends_with(LOG_DELIVERY_SUFFIX) {
            analysis.entries.push(AccessEntry {
                principal: "LogDelivery".to_string(),
                principal_name: Some("S3 log delivery".to_string()),
                principal_type: principal_type::SERVICE.to_string(),
                access_level: access_level.to_string(),
                granted_via: "ACL".to_string(),
                is_external: false,
                is_public: false,
                last_used_at: None,
                is_unused: false,
            });
            continue;
        }
        let canonical = {
            let id = xml_first(&grantee, "ID");
            if !id.is_empty() {
                id
            } else {
                xml_first(&grantee, "EmailAddress")
            }
        };
        if canonical.is_empty() || canonical == owner_id {
            continue;
        }
        analysis.external.push(canonical.clone());
        let display_name = xml_first(&grantee, "DisplayName");
        analysis.entries.push(AccessEntry {
            principal: canonical,
            principal_name: (!display_name.is_empty()).then_some(display_name),
            principal_type: principal_type::ACCOUNT.to_string(),
            access_level: access_level.to_string(),
            granted_via: "ACL".to_string(),
            is_external: true,
            is_public: false,
            last_used_at: None,
            is_unused: false,
        });
    }
    analysis
}

fn is_aws_s3_managed_key(key: &str) -> bool {
    key == "alias/aws/s3" || key.ends_with(":alias/aws/s3")
}

async fn read_bucket(
    ctx: &AccountContext<'_>,
    target: &BucketTarget,
    account_block: PublicAccessBlock,
    regions_by_bucket: &HashMap<String, String>,
) -> Result<CloudStoreRead, CallErr> {
    let mut bucket = target.clone();
    let mut parts: HashMap<&'static str, BucketPart> = HashMap::new();
    let mut refused_by_bucket: Option<CallErr> = None;

    for &(subresource, action) in BUCKET_PARTS {
        if let Some(ref err) = refused_by_bucket {
            let unread = ctx.notes.unread(action, err, false).await?;
            parts.insert(subresource, BucketPart::Unknown(unread, None));
            continue;
        }
        let read = read_bucket_part(ctx, &mut bucket, subresource, action).await?;
        if let BucketPart::Unknown(_, Some(ref err)) = read {
            if err.refusal_cause() == AwsRefusalCause::ResourcePolicy {
                refused_by_bucket = Some(err.clone());
            }
        }
        parts.insert(subresource, read);
    }

    let mut store = new_store(
        ctx,
        kind::AWS_S3_BUCKET,
        bucket.name.clone(),
        format!("arn:{}:s3:::{}", ctx.partition, bucket.name),
        Some(bucket.region.clone()),
    );

    for &(subresource, action) in BUCKET_PARTS {
        if let Some(BucketPart::Unknown(unread, _)) = parts.get(subresource) {
            add_store_warning(&mut store, ctx.notes.describe(unread, action));
        }
    }

    let bucket_block = match parts.get("publicAccessBlock") {
        Some(BucketPart::Set(text)) => read_public_access_block(text),
        Some(BucketPart::Unset) => NO_BLOCK,
        _ => UNKNOWN_BLOCK,
    };
    let ignore_public_acls = fact_any_of(&[
        bucket_block.ignore_public_acls,
        account_block.ignore_public_acls,
    ]);
    let restrict_public_buckets = fact_any_of(&[
        bucket_block.restrict_public_buckets,
        account_block.restrict_public_buckets,
    ]);
    set_fact(
        &mut store.posture,
        "blockPublicAccess",
        fact_any_of(&[
            is_fully_blocked(bucket_block),
            is_fully_blocked(account_block),
        ]),
    );

    let owner_enforced = match parts.get("ownershipControls") {
        Some(BucketPart::Set(text)) => {
            Some(xml_first(text, "ObjectOwnership") == "BucketOwnerEnforced")
        }
        Some(BucketPart::Unset) => Some(false),
        _ => None,
    };
    set_fact(&mut store.posture, "uniformAccess", owner_enforced);

    let acl = match parts.get("acl") {
        Some(BucketPart::Set(text)) => Some(analyze_acl(text)),
        _ => None,
    };
    let acl_counts = fact_all_of(&[fact_not(owner_enforced), fact_not(ignore_public_acls)]);
    let acl_public_read = fact_all_of(&[acl.as_ref().map(|a| a.public_read), acl_counts]);
    let acl_public_write = fact_all_of(&[acl.as_ref().map(|a| a.public_write), acl_counts]);

    let policy = match parts.get("policy") {
        Some(BucketPart::Set(text)) => {
            let parsed = analyze_policy(
                text,
                &S3_POLICY_ACTIONS,
                "The bucket policy",
                |acc| !ctx.internal.contains(acc),
                acl.as_ref().map(|a| a.owner_id.as_str()),
            );
            if parsed.is_none() {
                add_store_warning(
                    &mut store,
                    "The bucket policy is not JSON OneUptime can read.".to_string(),
                );
            }
            parsed
        }
        Some(BucketPart::Unset) => Some(PolicyAnalysis::default()),
        _ => None,
    };

    let aws_says_public = match parts.get("policyStatus") {
        Some(BucketPart::Set(text)) => read_flag(&xml_first(text, "IsPublic")),
        Some(BucketPart::Unset) => Some(false),
        _ => None,
    };

    let mut policy_read = policy.as_ref().map(|p| p.public_read);
    let mut policy_write = policy.as_ref().map(|p| p.public_write);
    let mut public_by_verdict = false;
    if aws_says_public == Some(false) {
        policy_read = Some(false);
        policy_write = Some(false);
    } else if aws_says_public == Some(true)
        && policy_read != Some(true)
        && policy_write != Some(true)
    {
        policy_read = Some(true);
        public_by_verdict = true;
    }

    let policy_counts = fact_not(restrict_public_buckets);
    let policy_public_read = fact_all_of(&[policy_read, policy_counts]);
    let policy_public_write = fact_all_of(&[policy_write, policy_counts]);

    set_fact(
        &mut store.posture,
        "publicRead",
        fact_any_of(&[policy_public_read, acl_public_read]),
    );
    set_fact(
        &mut store.posture,
        "publicWrite",
        fact_any_of(&[policy_public_write, acl_public_write]),
    );

    let mut reasons = Vec::new();
    if policy_public_read == Some(true) || policy_public_write == Some(true) {
        let policy_reason = policy
            .as_ref()
            .map(|p| p.public_reason.as_str())
            .filter(|r| !r.is_empty());
        if public_by_verdict || policy_reason.is_none() {
            reasons.push("AWS reports the bucket policy as public".to_string());
        } else if let Some(r) = policy_reason {
            reasons.push(r.to_string());
        }
    }
    if acl_public_read == Some(true) || acl_public_write == Some(true) {
        if let Some(ref a) = acl {
            reasons.push(a.public_reason.clone());
        }
    }
    if !reasons.is_empty() {
        store.posture.insert(
            "publicReason".to_string(),
            Value::String(format!("{}.", reasons.join("; "))),
        );
    }

    let mut external = Vec::new();
    if let Some(ref p) = policy {
        external.extend(external_principals(&p.grants));
    }
    if owner_enforced != Some(true) {
        if let Some(ref a) = acl {
            external.extend(a.external.clone());
        }
    }
    if policy.is_some() || !external.is_empty() {
        set_string_list(
            &mut store.posture,
            "sharedWithExternal",
            Some(unique_sorted(external)),
        );
    }

    if let Some(ref p) = policy {
        for grant in &p.grants {
            if grant.is_public
                && policy_public_read == Some(false)
                && policy_public_write == Some(false)
            {
                continue;
            }
            add_access(&mut store, grant_entry(grant, "Bucket policy"));
        }
    }
    if public_by_verdict && policy_public_read != Some(false) {
        add_access(
            &mut store,
            public_entry("Bucket policy".to_string(), level::READ, "*"),
        );
    }
    if owner_enforced != Some(true) {
        if let Some(ref a) = acl {
            for entry in &a.entries {
                if entry.is_public && acl_counts == Some(false) {
                    continue;
                }
                add_access(&mut store, entry.clone());
            }
        }
    }

    set_fact(
        &mut store.posture,
        "encryptionInTransitEnforced",
        policy.as_ref().map(|p| p.secure_transport_denied),
    );
    if let Some(ref p) = policy {
        if !p.minimum_tls_version.is_empty() {
            store.posture.insert(
                "minimumTlsVersion".to_string(),
                Value::String(p.minimum_tls_version.clone()),
            );
        }
    }

    match parts.get("encryption") {
        Some(BucketPart::Set(text)) => {
            let algorithm = xml_first(text, "SSEAlgorithm");
            let key = xml_first(text, "KMSMasterKeyID");
            set_fact(
                &mut store.posture,
                "encryptedAtRest",
                Some(!algorithm.is_empty()),
            );
            set_fact(
                &mut store.posture,
                "customerManagedKey",
                Some(
                    (algorithm == "aws:kms" || algorithm == "aws:kms:dsse")
                        && !key.is_empty()
                        && !is_aws_s3_managed_key(&key),
                ),
            );
        }
        Some(BucketPart::Unset) => {
            set_fact(&mut store.posture, "encryptedAtRest", Some(false));
            set_fact(&mut store.posture, "customerManagedKey", Some(false));
        }
        _ => {
            set_fact(&mut store.posture, "encryptedAtRest", None);
            set_fact(&mut store.posture, "customerManagedKey", None);
        }
    }

    let versioning = match parts.get("versioning") {
        Some(BucketPart::Set(text)) => Some(xml_first(text, "Status") == "Enabled"),
        Some(BucketPart::Unset) => Some(false),
        _ => None,
    };
    set_fact(&mut store.posture, "versioning", versioning);

    let logging = match parts.get("logging") {
        Some(BucketPart::Set(text)) => Some(!read_tags(text, "LoggingEnabled").is_empty()),
        Some(BucketPart::Unset) => Some(false),
        _ => None,
    };
    set_fact(&mut store.posture, "accessLogging", logging);

    match parts.get("replication") {
        Some(BucketPart::Set(text)) => {
            let mut regions = Vec::new();
            for rule in read_tags(text, "Rule") {
                if xml_field(&rule, "Status") != "Enabled" {
                    continue;
                }
                let dest = xml_field(&xml_field(&rule, "Destination"), "Bucket");
                let name = if dest.starts_with("arn:") {
                    dest.split(":::").nth(1).unwrap_or("")
                } else {
                    dest.as_str()
                };
                if let Some(r) = regions_by_bucket.get(name) {
                    if !r.is_empty() && r != &bucket.region {
                        regions.push(r.clone());
                    }
                }
            }
            set_string_list(
                &mut store.posture,
                "replicationRegions",
                Some(unique_sorted(regions)),
            );
        }
        Some(BucketPart::Unset) => {
            set_string_list(&mut store.posture, "replicationRegions", Some(Vec::new()));
        }
        _ => {}
    }

    match parts.get("tagging") {
        Some(BucketPart::Set(text)) => {
            store.tags = read_xml_tag_set(text);
        }
        Some(BucketPart::Unset) => {
            store.tags = Map::new();
        }
        _ => {}
    }

    store.region = Some(bucket.region);
    Ok(store)
}

async fn read_s3(ctx: &AccountContext<'_>) -> Result<Vec<CloudStoreRead>, CallErr> {
    let listing = list_buckets(ctx).await?;
    let (raw_buckets, complete) = match listing {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    if !complete {
        ctx.notes.mark_incomplete().await;
    }

    let mut buckets = Vec::with_capacity(raw_buckets.len());
    for bucket in raw_buckets {
        if !bucket.region.is_empty() {
            buckets.push(bucket);
        } else {
            let region = locate_bucket(ctx, &bucket.name).await?;
            buckets.push(BucketTarget {
                name: bucket.name,
                region,
            });
        }
    }

    let regions_by_bucket: HashMap<String, String> = buckets
        .iter()
        .map(|b| (b.name.clone(), b.region.clone()))
        .collect();
    let named: Vec<BucketTarget> = if ctx.regions_named {
        buckets
            .into_iter()
            .filter(|b| ctx.regions.contains(&b.region))
            .collect()
    } else {
        buckets
    };
    if named.len() > AWS_DATA_SECURITY_MAX_BUCKETS {
        ctx.notes.mark_incomplete().await;
        ctx.notes
            .note(format!(
                "The account has {} buckets: the first {AWS_DATA_SECURITY_MAX_BUCKETS} were read.",
                named.len()
            ))
            .await;
    }
    let chosen: Vec<BucketTarget> = named
        .into_iter()
        .take(AWS_DATA_SECURITY_MAX_BUCKETS)
        .collect();
    if chosen.is_empty() {
        return Ok(Vec::new());
    }

    let account_block = read_account_public_access_block(ctx).await?;
    let rbb = &regions_by_bucket;
    let outcomes: Vec<(String, Result<CloudStoreRead, CallErr>)> = stream::iter(chosen)
        .map(|bucket| async move {
            let name = bucket.name.clone();
            let res = read_bucket(ctx, &bucket, account_block, rbb).await;
            (name, res)
        })
        .buffer_unordered(BUCKET_CONCURRENCY)
        .collect()
        .await;

    let mut stores = Vec::new();
    for (name, outcome) in outcomes {
        match outcome {
            Ok(store) => stores.push(store),
            Err(err) => {
                if err.is_authentication() {
                    return Err(err);
                }
                ctx.notes.mark_incomplete().await;
                ctx.notes
                    .note(format!(
                        "Could not read the bucket {name}: {}",
                        err.message()
                    ))
                    .await;
            }
        }
    }
    Ok(stores)
}

// ---------------------------------------------------------------------
// RDS & Aurora
// ---------------------------------------------------------------------

struct SnapshotApi {
    list_action: &'static str,
    list_iam: &'static str,
    item_tag: &'static str,
    id_tag: &'static str,
    source_tag: &'static str,
    arn_tag: &'static str,
    encrypted_tag: &'static str,
    arn_resource: &'static str,
    attributes_action: &'static str,
    attributes_iam: &'static str,
    attributes_id_param: &'static str,
    attribute_tag: &'static str,
}

const INSTANCE_SNAPSHOTS: SnapshotApi = SnapshotApi {
    list_action: "DescribeDBSnapshots",
    list_iam: "rds:DescribeDBSnapshots",
    item_tag: "DBSnapshot",
    id_tag: "DBSnapshotIdentifier",
    source_tag: "DBInstanceIdentifier",
    arn_tag: "DBSnapshotArn",
    encrypted_tag: "Encrypted",
    arn_resource: "snapshot",
    attributes_action: "DescribeDBSnapshotAttributes",
    attributes_iam: "rds:DescribeDBSnapshotAttributes",
    attributes_id_param: "DBSnapshotIdentifier",
    attribute_tag: "DBSnapshotAttribute",
};

const CLUSTER_SNAPSHOTS: SnapshotApi = SnapshotApi {
    list_action: "DescribeDBClusterSnapshots",
    list_iam: "rds:DescribeDBClusterSnapshots",
    item_tag: "DBClusterSnapshot",
    id_tag: "DBClusterSnapshotIdentifier",
    source_tag: "DBClusterIdentifier",
    arn_tag: "DBClusterSnapshotArn",
    encrypted_tag: "StorageEncrypted",
    arn_resource: "cluster-snapshot",
    attributes_action: "DescribeDBClusterSnapshotAttributes",
    attributes_iam: "rds:DescribeDBClusterSnapshotAttributes",
    attributes_id_param: "DBClusterSnapshotIdentifier",
    attribute_tag: "DBClusterSnapshotAttribute",
};

struct SnapshotRead {
    id: String,
    arn: String,
    source: String,
    encrypted: Option<bool>,
    key_id: String,
    is_public: Option<bool>,
    shared_with: Vec<String>,
    shares_unread: Option<Unread>,
}

struct SnapshotListing {
    snapshots: Vec<SnapshotRead>,
    complete: bool,
}

async fn read_rds_snapshots(
    ctx: &AccountContext<'_>,
    region: &str,
    api: &SnapshotApi,
) -> Result<Answer<SnapshotListing>, CallErr> {
    let listed = describe_pages(
        ctx,
        region,
        "rds",
        RDS_VERSION,
        api.list_action,
        api.list_iam,
        api.item_tag,
        "snapshot list request",
        &[("SnapshotType", "manual")],
        AWS_DATA_SECURITY_MAX_SNAPSHOTS_PER_REGION,
    )
    .await?;

    let (items, complete) = match listed {
        Ok(v) => v,
        Err(unread) => return Ok(Err(unread)),
    };

    let mut snapshots = Vec::new();
    for item in items {
        let id = xml_field(&item, api.id_tag);
        if id.is_empty() {
            continue;
        }
        let shares = ctx
            .attempt(api.attributes_iam, || async {
                let text = ctx
                    .query_call(
                        region,
                        "rds",
                        &[
                            ("Action", api.attributes_action.to_string()),
                            ("Version", RDS_VERSION.to_string()),
                            (api.attributes_id_param, id.clone()),
                        ],
                        "snapshot share request",
                    )
                    .await?;
                let values: Vec<String> = read_tags(&text, api.attribute_tag)
                    .into_iter()
                    .filter(|attr| xml_field(attr, "AttributeName") == "restore")
                    .flat_map(|attr| read_tags(&attr, "AttributeValue"))
                    .collect();
                Ok(values)
            })
            .await?;

        let (is_public, shared_with, shares_unread) = match shares {
            Ok(values) => {
                let public = values.iter().any(|v| v == "all");
                let shared = unique_sorted(values.into_iter().filter(|v| v != "all"));
                (Some(public), shared, None)
            }
            Err(unread) => (None, Vec::new(), Some(unread)),
        };

        snapshots.push(SnapshotRead {
            id,
            arn: xml_field(&item, api.arn_tag),
            source: xml_field(&item, api.source_tag),
            encrypted: read_flag(&xml_field(&item, api.encrypted_tag)),
            key_id: xml_field(&item, "KmsKeyId"),
            is_public,
            shared_with,
            shares_unread,
        });
    }

    if !complete {
        ctx.notes.mark_incomplete().await;
    }

    Ok(Ok(SnapshotListing {
        snapshots,
        complete,
    }))
}

fn add_snapshot_access(
    ctx: &AccountContext<'_>,
    store: &mut CloudStoreRead,
    snapshot: &SnapshotRead,
) {
    if snapshot.is_public == Some(true) {
        add_access(
            store,
            public_entry(format!("Public snapshot {}", snapshot.id), level::READ, "*"),
        );
    }
    for account in &snapshot.shared_with {
        add_access(
            store,
            AccessEntry {
                principal: account.clone(),
                principal_name: None,
                principal_type: principal_type::ACCOUNT.to_string(),
                access_level: level::READ.to_string(),
                granted_via: format!("Shared snapshot {}", snapshot.id),
                is_external: !ctx.internal.contains(account),
                is_public: false,
                last_used_at: None,
                is_unused: false,
            },
        );
    }
}

fn apply_snapshots(
    ctx: &AccountContext<'_>,
    store: &mut CloudStoreRead,
    source_id: &str,
    listing: &Answer<SnapshotListing>,
    list_action: &str,
    attributes_action: &str,
) {
    let Ok(listed) = listing else {
        set_fact(&mut store.posture, "snapshotPublic", None);
        if let Err(unread) = listing {
            add_store_warning(store, ctx.notes.describe(unread, list_action));
        }
        return;
    };

    let own: Vec<&SnapshotRead> = listed
        .snapshots
        .iter()
        .filter(|s| s.source == source_id)
        .collect();
    let all_read = listed.complete && own.iter().all(|s| s.is_public.is_some());
    let pub_facts: Vec<Option<bool>> = own.iter().map(|s| s.is_public).collect();
    let is_public = fact_any_of(&pub_facts);
    let external = unique_sorted(
        own.iter()
            .flat_map(|s| s.shared_with.iter())
            .filter(|acc| !ctx.internal.contains(*acc))
            .cloned(),
    );

    set_fact(
        &mut store.posture,
        "snapshotPublic",
        if is_public == Some(false) && !all_read {
            None
        } else {
            is_public
        },
    );
    if all_read || !external.is_empty() {
        set_string_list(&mut store.posture, "snapshotSharedWith", Some(external));
    }
    let shared_ids: Vec<String> = own
        .iter()
        .filter(|s| {
            s.is_public == Some(true) || s.shared_with.iter().any(|acc| !ctx.internal.contains(acc))
        })
        .map(|s| s.id.clone())
        .collect();
    set_string_list(&mut store.posture, "sharedSnapshotIds", Some(shared_ids));

    for snapshot in own {
        add_snapshot_access(ctx, store, snapshot);
        if let Some(ref unread) = snapshot.shares_unread {
            add_store_warning(store, ctx.notes.describe(unread, attributes_action));
        }
    }
}

async fn snapshot_store(
    ctx: &AccountContext<'_>,
    region: &str,
    snapshot: &SnapshotRead,
    api: &SnapshotApi,
) -> CloudStoreRead {
    let arn = if snapshot.arn.is_empty() {
        arn_of(
            ctx,
            "rds",
            region,
            &format!("{}:{}", api.arn_resource, snapshot.id),
        )
    } else {
        snapshot.arn.clone()
    };
    let mut store = new_store(
        ctx,
        kind::AWS_RDS_SNAPSHOT,
        snapshot.id.clone(),
        arn,
        Some(region.to_string()),
    );
    let external: Vec<String> = snapshot
        .shared_with
        .iter()
        .filter(|acc| !ctx.internal.contains(*acc))
        .cloned()
        .collect();

    set_fact(&mut store.posture, "snapshotPublic", snapshot.is_public);
    if snapshot.is_public.is_some() || !external.is_empty() {
        set_string_list(&mut store.posture, "snapshotSharedWith", Some(external));
    }
    set_fact(&mut store.posture, "encryptedAtRest", snapshot.encrypted);
    let cmk = customer_key_fact(ctx, region, snapshot.encrypted, &snapshot.key_id).await;
    set_fact(&mut store.posture, "customerManagedKey", cmk);
    add_snapshot_access(ctx, &mut store, snapshot);
    if let Some(ref unread) = snapshot.shares_unread {
        add_store_warning(&mut store, ctx.notes.describe(unread, api.attributes_iam));
    }
    store
}

async fn note_capped(ctx: &AccountContext<'_>, what: &str, region: &str, complete: bool) {
    if !complete {
        ctx.notes.mark_incomplete().await;
        ctx.notes
            .note(format!(
                "More {what} in {region} than one read takes: the first {AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION} were read."
            ))
            .await;
    }
}

async fn read_rds(ctx: &AccountContext<'_>, region: &str) -> Result<Vec<CloudStoreRead>, CallErr> {
    let instances = describe_pages(
        ctx,
        region,
        "rds",
        RDS_VERSION,
        "DescribeDBInstances",
        "rds:DescribeDBInstances",
        "DBInstance",
        "database list request",
        &[],
        AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION,
    )
    .await?;
    let clusters = describe_pages(
        ctx,
        region,
        "rds",
        RDS_VERSION,
        "DescribeDBClusters",
        "rds:DescribeDBClusters",
        "DBCluster",
        "database cluster list request",
        &[],
        AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION,
    )
    .await?;
    let instance_snapshots = read_rds_snapshots(ctx, region, &INSTANCE_SNAPSHOTS).await?;
    let cluster_snapshots = read_rds_snapshots(ctx, region, &CLUSTER_SNAPSHOTS).await?;

    if instances.is_err()
        || clusters.is_err()
        || instance_snapshots.is_err()
        || cluster_snapshots.is_err()
    {
        ctx.notes.mark_incomplete().await;
    }

    let mut stores = Vec::new();
    let mut member_public: HashMap<String, Option<bool>> = HashMap::new();
    let mut instance_ids: HashSet<String> = HashSet::new();

    if let Ok((ref items, complete)) = instances {
        note_capped(ctx, "databases", region, complete).await;
        for item in items {
            let id = xml_field(item, "DBInstanceIdentifier");
            if id.is_empty() {
                continue;
            }
            instance_ids.insert(id.clone());
            let publicly_accessible = read_flag(&xml_field(item, "PubliclyAccessible"));
            if !xml_field(item, "DBClusterIdentifier").is_empty() {
                member_public.insert(id, publicly_accessible);
                continue;
            }
            let arn = {
                let raw = xml_field(item, "DBInstanceArn");
                if raw.is_empty() {
                    arn_of(ctx, "rds", region, &format!("db:{id}"))
                } else {
                    raw
                }
            };
            let mut store = new_store(
                ctx,
                kind::AWS_RDS_INSTANCE,
                id.clone(),
                arn,
                Some(region.to_string()),
            );
            let encrypted = read_flag(&xml_field(item, "StorageEncrypted"));
            let retention = read_number(&xml_field(item, "BackupRetentionPeriod"));
            set_fact(
                &mut store.posture,
                "publicNetworkAccess",
                publicly_accessible,
            );
            set_fact(&mut store.posture, "encryptedAtRest", encrypted);
            let cmk = customer_key_fact(ctx, region, encrypted, &xml_field(item, "KmsKeyId")).await;
            set_fact(&mut store.posture, "customerManagedKey", cmk);
            set_opt_number(&mut store.posture, "backupRetentionDays", retention);
            set_fact(
                &mut store.posture,
                "backupsEnabled",
                retention.map(|r| r > 0.0),
            );
            set_fact(
                &mut store.posture,
                "deletionProtection",
                read_flag(&xml_field(item, "DeletionProtection")),
            );
            let mut replica_arns = read_tags(
                &xml_field(item, "ReadReplicaDBInstanceIdentifiers"),
                "ReadReplicaDBInstanceIdentifier",
            );
            replica_arns.extend(read_tags(
                &xml_field(item, "DBInstanceAutomatedBackupsReplications"),
                "DBInstanceAutomatedBackupsArn",
            ));
            set_string_list(
                &mut store.posture,
                "replicationRegions",
                Some(other_regions(region, &replica_arns)),
            );
            store.tags = read_xml_tag_set(&xml_field(item, "TagList"));
            apply_snapshots(
                ctx,
                &mut store,
                &id,
                &instance_snapshots,
                INSTANCE_SNAPSHOTS.list_iam,
                INSTANCE_SNAPSHOTS.attributes_iam,
            );
            stores.push(store);
        }
    }

    let mut cluster_ids: HashSet<String> = HashSet::new();
    if let Ok((ref items, complete)) = clusters {
        note_capped(ctx, "database clusters", region, complete).await;
        for item in items {
            let id = xml_field(item, "DBClusterIdentifier");
            if id.is_empty() {
                continue;
            }
            cluster_ids.insert(id.clone());
            let members: Vec<String> =
                read_tags(&xml_field(item, "DBClusterMembers"), "DBClusterMember")
                    .into_iter()
                    .map(|m| xml_field(&m, "DBInstanceIdentifier"))
                    .filter(|m| !m.is_empty())
                    .collect();
            let own_setting = read_flag(&xml_field(item, "PubliclyAccessible"));
            let store_kind = if xml_field(item, "Engine").starts_with("docdb") {
                kind::AWS_DOCUMENTDB_CLUSTER
            } else {
                kind::AWS_RDS_CLUSTER
            };
            let arn = {
                let raw = xml_field(item, "DBClusterArn");
                if raw.is_empty() {
                    arn_of(ctx, "rds", region, &format!("cluster:{id}"))
                } else {
                    raw
                }
            };
            let mut store = new_store(ctx, store_kind, id.clone(), arn, Some(region.to_string()));
            let encrypted = read_flag(&xml_field(item, "StorageEncrypted"));
            let retention = read_number(&xml_field(item, "BackupRetentionPeriod"));

            let public_network = if own_setting.is_some() {
                own_setting
            } else if members.is_empty() {
                Some(false)
            } else {
                let facts: Vec<Option<bool>> = members
                    .iter()
                    .map(|m| {
                        if instances.is_ok() {
                            member_public.get(m).copied().flatten()
                        } else {
                            None
                        }
                    })
                    .collect();
                fact_any_of(&facts)
            };
            set_fact(&mut store.posture, "publicNetworkAccess", public_network);
            set_fact(&mut store.posture, "encryptedAtRest", encrypted);
            let cmk = customer_key_fact(ctx, region, encrypted, &xml_field(item, "KmsKeyId")).await;
            set_fact(&mut store.posture, "customerManagedKey", cmk);
            set_opt_number(&mut store.posture, "backupRetentionDays", retention);
            set_fact(
                &mut store.posture,
                "backupsEnabled",
                retention.map(|r| r > 0.0),
            );
            set_fact(
                &mut store.posture,
                "deletionProtection",
                read_flag(&xml_field(item, "DeletionProtection")),
            );
            let replicas = read_tags(
                &xml_field(item, "ReadReplicaIdentifiers"),
                "ReadReplicaIdentifier",
            );
            set_string_list(
                &mut store.posture,
                "replicationRegions",
                Some(other_regions(region, &replicas)),
            );
            store.tags = read_xml_tag_set(&xml_field(item, "TagList"));
            apply_snapshots(
                ctx,
                &mut store,
                &id,
                &cluster_snapshots,
                CLUSTER_SNAPSHOTS.list_iam,
                CLUSTER_SNAPSHOTS.attributes_iam,
            );
            stores.push(store);
        }
    }

    if let (Ok((_, true)), Ok(ref snap_list)) = (&instances, &instance_snapshots) {
        for snapshot in &snap_list.snapshots {
            if !instance_ids.contains(&snapshot.source) {
                stores.push(snapshot_store(ctx, region, snapshot, &INSTANCE_SNAPSHOTS).await);
            }
        }
    }
    if let (Ok((_, true)), Ok(ref snap_list)) = (&clusters, &cluster_snapshots) {
        for snapshot in &snap_list.snapshots {
            if !cluster_ids.contains(&snapshot.source) {
                stores.push(snapshot_store(ctx, region, snapshot, &CLUSTER_SNAPSHOTS).await);
            }
        }
    }

    Ok(stores)
}

// ---------------------------------------------------------------------
// DynamoDB
// ---------------------------------------------------------------------

async fn read_dynamodb(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let listed = ctx
        .attempt("dynamodb:ListTables", || async {
            let mut names = Vec::new();
            let mut start = String::new();
            let max = AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION;
            for _ in 0..MAX_PAGES {
                let mut body = json!({ "Limit": PAGE_SIZE });
                if !start.is_empty() {
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert(
                            "ExclusiveStartTableName".to_string(),
                            Value::String(start.clone()),
                        );
                    }
                }
                let ans = ctx
                    .json_call(
                        region,
                        "dynamodb",
                        "DynamoDB_20120810.ListTables",
                        "1.0",
                        &body,
                        "table list request",
                    )
                    .await?;
                if let Some(arr) = ans.get("TableNames").and_then(Value::as_array) {
                    for raw in arr {
                        let name = json_text(Some(raw));
                        if !name.is_empty() {
                            names.push(name);
                        }
                    }
                }
                let next = json_text(ans.get("LastEvaluatedTableName"));
                if next.is_empty() || next == start {
                    let complete = names.len() <= max;
                    names.truncate(max);
                    return Ok((names, complete));
                }
                if names.len() >= max {
                    names.truncate(max);
                    return Ok((names, false));
                }
                start = next;
            }
            names.truncate(max);
            Ok((names, false))
        })
        .await?;

    let (names, complete) = match listed {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    note_capped(ctx, "tables", region, complete).await;

    let mut stores = Vec::new();
    for name in names {
        let described = ctx
            .attempt("dynamodb:DescribeTable", || async {
                let ans = ctx
                    .json_call(
                        region,
                        "dynamodb",
                        "DynamoDB_20120810.DescribeTable",
                        "1.0",
                        &json!({ "TableName": name }),
                        "table request",
                    )
                    .await?;
                Ok(ans
                    .get("Table")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default())
            })
            .await?;

        let backups = ctx
            .attempt("dynamodb:DescribeContinuousBackups", || async {
                let ans = ctx
                    .json_call(
                        region,
                        "dynamodb",
                        "DynamoDB_20120810.DescribeContinuousBackups",
                        "1.0",
                        &json!({ "TableName": name }),
                        "table backup request",
                    )
                    .await?;
                Ok(ans
                    .get("ContinuousBackupsDescription")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default())
            })
            .await?;

        let table_arn = described
            .as_ref()
            .ok()
            .map(|t| json_text(t.get("TableArn")))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| arn_of(ctx, "dynamodb", region, &format!("table/{name}")));
        let mut store = new_store(
            ctx,
            kind::AWS_DYNAMODB_TABLE,
            name,
            table_arn,
            Some(region.to_string()),
        );
        set_fact(&mut store.posture, "encryptedAtRest", Some(true));

        match described {
            Ok(table) => {
                let sse = table.get("SSEDescription").and_then(Value::as_object);
                let cmk = if sse
                    .map(|s| json_text(s.get("SSEType")).to_uppercase())
                    .as_deref()
                    == Some("KMS")
                {
                    let key_arn = sse
                        .map(|s| json_text(s.get("KMSMasterKeyArn")))
                        .unwrap_or_default();
                    is_customer_managed_key(ctx, region, &key_arn).await
                } else {
                    Some(false)
                };
                set_fact(&mut store.posture, "customerManagedKey", cmk);
                set_fact(
                    &mut store.posture,
                    "deletionProtection",
                    Some(json_flag(table.get("DeletionProtectionEnabled")).unwrap_or(false)),
                );
                let replicas: Vec<String> = table
                    .get("Replicas")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|raw| raw.as_object())
                            .map(|obj| json_text(obj.get("RegionName")))
                            .filter(|other| !other.is_empty() && other != region)
                            .collect()
                    })
                    .unwrap_or_default();
                set_string_list(
                    &mut store.posture,
                    "replicationRegions",
                    Some(unique_sorted(replicas)),
                );
                store.size_in_bytes = json_number(table.get("TableSizeBytes")).map(|n| n as i64);
                store.object_count = json_number(table.get("ItemCount")).map(|n| n as i64);
            }
            Err(unread) => {
                set_fact(&mut store.posture, "customerManagedKey", None);
                set_fact(&mut store.posture, "deletionProtection", None);
                add_store_warning(
                    &mut store,
                    ctx.notes.describe(&unread, "dynamodb:DescribeTable"),
                );
            }
        }

        match backups {
            Ok(desc) => {
                let recovery = desc
                    .get("PointInTimeRecoveryDescription")
                    .and_then(Value::as_object);
                let enabled = recovery
                    .map(|r| json_text(r.get("PointInTimeRecoveryStatus")).to_uppercase())
                    .as_deref()
                    == Some("ENABLED");
                set_fact(&mut store.posture, "pointInTimeRecovery", Some(enabled));
                if enabled {
                    let days = recovery
                        .and_then(|r| json_number(r.get("RecoveryPeriodInDays")))
                        .unwrap_or(35.0);
                    set_opt_number(&mut store.posture, "backupRetentionDays", Some(days));
                }
            }
            Err(unread) => {
                set_fact(&mut store.posture, "pointInTimeRecovery", None);
                add_store_warning(
                    &mut store,
                    ctx.notes
                        .describe(&unread, "dynamodb:DescribeContinuousBackups"),
                );
            }
        }

        stores.push(store);
    }
    Ok(stores)
}

// ---------------------------------------------------------------------
// Redshift
// ---------------------------------------------------------------------

async fn read_redshift(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let clusters = describe_pages(
        ctx,
        region,
        "redshift",
        REDSHIFT_VERSION,
        "DescribeClusters",
        "redshift:DescribeClusters",
        "Cluster",
        "warehouse list request",
        &[],
        AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION,
    )
    .await?;

    let (items, complete) = match clusters {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    note_capped(ctx, "warehouses", region, complete).await;

    let mut stores = Vec::new();
    for item in items {
        let id = xml_field(&item, "ClusterIdentifier");
        if id.is_empty() {
            continue;
        }
        let logging = ctx
            .attempt("redshift:DescribeLoggingStatus", || async {
                let text = ctx
                    .query_call(
                        region,
                        "redshift",
                        &[
                            ("Action", "DescribeLoggingStatus".to_string()),
                            ("Version", REDSHIFT_VERSION.to_string()),
                            ("ClusterIdentifier", id.clone()),
                        ],
                        "warehouse logging request",
                    )
                    .await?;
                Ok(read_flag(&read_tag(&text, "LoggingEnabled")))
            })
            .await?;

        let mut store = new_store(
            ctx,
            kind::AWS_REDSHIFT_CLUSTER,
            id.clone(),
            arn_of(ctx, "redshift", region, &format!("cluster:{id}")),
            Some(region.to_string()),
        );
        let encrypted = read_flag(&xml_field(&item, "Encrypted"));
        let retention = read_number(&xml_field(&item, "AutomatedSnapshotRetentionPeriod"));
        let copied_to = xml_field(
            &xml_field(&item, "ClusterSnapshotCopyStatus"),
            "DestinationRegion",
        );

        set_fact(
            &mut store.posture,
            "publicNetworkAccess",
            read_flag(&xml_field(&item, "PubliclyAccessible")),
        );
        set_fact(&mut store.posture, "encryptedAtRest", encrypted);
        let cmk = customer_key_fact(ctx, region, encrypted, &xml_field(&item, "KmsKeyId")).await;
        set_fact(&mut store.posture, "customerManagedKey", cmk);
        set_opt_number(&mut store.posture, "backupRetentionDays", retention);
        set_fact(
            &mut store.posture,
            "backupsEnabled",
            retention.map(|r| r > 0.0),
        );
        let repl = if !copied_to.is_empty() && copied_to != region && is_aws_region(&copied_to) {
            vec![copied_to]
        } else {
            Vec::new()
        };
        set_string_list(&mut store.posture, "replicationRegions", Some(repl));
        store.tags = read_xml_tag_set(&xml_field(&item, "Tags"));

        match logging {
            Ok(flag) => set_fact(&mut store.posture, "accessLogging", flag),
            Err(unread) => {
                set_fact(&mut store.posture, "accessLogging", None);
                add_store_warning(
                    &mut store,
                    ctx.notes
                        .describe(&unread, "redshift:DescribeLoggingStatus"),
                );
            }
        }
        stores.push(store);
    }
    Ok(stores)
}

// ---------------------------------------------------------------------
// OpenSearch Service
// ---------------------------------------------------------------------

fn tls_of_policy(policy: &str) -> String {
    let upper = policy.to_uppercase();
    let Some(idx) = upper.find("TLS-") else {
        return String::new();
    };
    let rest = &policy.as_bytes()[idx + 4..];
    if rest.len() >= 3 && rest[0].is_ascii_digit() && rest[1] == b'-' && rest[2].is_ascii_digit() {
        format!("{}.{}", rest[0] as char, rest[2] as char)
    } else {
        String::new()
    }
}

async fn read_opensearch_domain(
    ctx: &AccountContext<'_>,
    region: &str,
    name: &str,
    status: Option<&Map<String, Value>>,
    unread: Option<&Unread>,
) -> CloudStoreRead {
    let arn = status
        .map(|s| json_text(s.get("ARN")))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| arn_of(ctx, "es", region, &format!("domain/{name}")));
    let mut store = new_store(
        ctx,
        kind::AWS_OPENSEARCH_DOMAIN,
        name.to_string(),
        arn,
        Some(region.to_string()),
    );
    let Some(status) = status else {
        set_fact(&mut store.posture, "publicRead", None);
        set_fact(&mut store.posture, "publicNetworkAccess", None);
        set_fact(&mut store.posture, "encryptedAtRest", None);
        set_fact(&mut store.posture, "encryptionInTransitEnforced", None);
        if let Some(u) = unread {
            add_store_warning(&mut store, ctx.notes.describe(u, "es:DescribeDomains"));
        }
        return store;
    };

    let vpc = status.get("VPCOptions").and_then(Value::as_object);
    let endpoints = status.get("Endpoints").and_then(Value::as_object);
    let in_vpc = vpc.is_some_and(|v| !json_text(v.get("VPCId")).is_empty())
        || endpoints.is_some_and(|e| !json_text(e.get("vpc")).is_empty());
    let at_rest = status
        .get("EncryptionAtRestOptions")
        .and_then(Value::as_object);
    let endpoint = status
        .get("DomainEndpointOptions")
        .and_then(Value::as_object);
    let security = status
        .get("AdvancedSecurityOptions")
        .and_then(Value::as_object);
    let audit = status
        .get("LogPublishingOptions")
        .and_then(Value::as_object)
        .and_then(|l| l.get("AUDIT_LOGS"))
        .and_then(Value::as_object);
    let encrypted = at_rest.and_then(|a| json_flag(a.get("Enabled")));
    let asks_for_user = security.and_then(|s| json_flag(s.get("Enabled"))) == Some(true)
        && security.and_then(|s| json_flag(s.get("AnonymousAuthEnabled"))) != Some(true);

    let policy_text = json_text(status.get("AccessPolicies"));
    let policy = if policy_text.is_empty() {
        Some(PolicyAnalysis::default())
    } else {
        analyze_policy(
            &policy_text,
            &OPENSEARCH_POLICY_ACTIONS,
            "The access policy",
            |acc| !ctx.internal.contains(acc),
            None,
        )
    };
    let reachable = !in_vpc && !asks_for_user;

    set_fact(&mut store.posture, "publicNetworkAccess", Some(!in_vpc));
    let public_read = policy.as_ref().map(|p| p.public_read && reachable);
    let public_write = policy.as_ref().map(|p| p.public_write && reachable);
    set_fact(&mut store.posture, "publicRead", public_read);
    set_fact(&mut store.posture, "publicWrite", public_write);

    if public_read == Some(true) || public_write == Some(true) {
        if let Some(ref p) = policy {
            store.posture.insert(
                "publicReason".to_string(),
                Value::String(format!(
                    "{}, and the domain is not in a VPC.",
                    p.public_reason
                )),
            );
        }
    }
    if policy.is_none() {
        add_store_warning(
            &mut store,
            "The access policy is not JSON OneUptime can read.".to_string(),
        );
    }
    if let Some(ref p) = policy {
        set_string_list(
            &mut store.posture,
            "sharedWithExternal",
            Some(unique_sorted(external_principals(&p.grants))),
        );
        for grant in &p.grants {
            if grant.is_public && !reachable {
                continue;
            }
            add_access(&mut store, grant_entry(grant, "Access policy"));
        }
    }

    set_fact(&mut store.posture, "encryptedAtRest", encrypted);
    let kms_key = at_rest
        .map(|a| json_text(a.get("KmsKeyId")))
        .unwrap_or_default();
    let cmk = customer_key_fact(ctx, region, encrypted, &kms_key).await;
    set_fact(&mut store.posture, "customerManagedKey", cmk);
    let n2n = status
        .get("NodeToNodeEncryptionOptions")
        .and_then(Value::as_object)
        .and_then(|o| json_flag(o.get("Enabled")));
    let https = endpoint.and_then(|e| json_flag(e.get("EnforceHTTPS")));
    set_fact(
        &mut store.posture,
        "encryptionInTransitEnforced",
        fact_all_of(&[n2n, https]),
    );
    let tls_policy = endpoint
        .map(|e| json_text(e.get("TLSSecurityPolicy")))
        .unwrap_or_default();
    let tls_ver = tls_of_policy(&tls_policy);
    store.posture.insert(
        "minimumTlsVersion".to_string(),
        if tls_ver.is_empty() {
            Value::Null
        } else {
            Value::String(tls_ver)
        },
    );
    set_fact(
        &mut store.posture,
        "accessLogging",
        Some(audit.and_then(|a| json_flag(a.get("Enabled"))) == Some(true)),
    );
    store
}

async fn read_opensearch(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let listed = ctx
        .attempt("es:ListDomainNames", || async {
            let ans = ctx
                .rest_call(
                    region,
                    "es",
                    None,
                    Method::GET,
                    "/2021-01-01/domain",
                    &[],
                    &[],
                    &[],
                    "search domain list request",
                    true,
                )
                .await?;
            let parsed: Option<Value> = serde_json::from_slice(&ans.bytes).ok();
            let names: Vec<String> = parsed
                .as_ref()
                .and_then(|j| j.get("DomainNames"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|raw| raw.as_object())
                        .map(|obj| json_text(obj.get("DomainName")))
                        .filter(|n| !n.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            Ok(names)
        })
        .await?;

    let all_names = match listed {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    let complete = all_names.len() <= AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION;
    note_capped(ctx, "search domains", region, complete).await;
    let names: Vec<String> = all_names
        .into_iter()
        .take(AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION)
        .collect();

    let mut stores = Vec::new();
    for batch in names.chunks(OPENSEARCH_DESCRIBE_BATCH) {
        let body = json!({ "DomainNames": batch }).to_string();
        let described = ctx
            .attempt("es:DescribeDomains", || async {
                let ans = ctx
                    .rest_call(
                        region,
                        "es",
                        None,
                        Method::POST,
                        "/2021-01-01/opensearch/domain-info",
                        &[],
                        &[("content-type", "application/json")],
                        body.as_bytes(),
                        "search domain request",
                        true,
                    )
                    .await?;
                let parsed: Option<Value> = serde_json::from_slice(&ans.bytes).ok();
                let list: Vec<Map<String, Value>> = parsed
                    .as_ref()
                    .and_then(|j| j.get("DomainStatusList"))
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(|v| v.as_object().cloned()).collect())
                    .unwrap_or_default();
                Ok(list)
            })
            .await?;

        for name in batch {
            let status = described.as_ref().ok().and_then(|list| {
                list.iter()
                    .find(|cand| json_text(cand.get("DomainName")) == *name)
            });
            let unread = described.as_ref().err();
            stores.push(read_opensearch_domain(ctx, region, name, status, unread).await);
        }
    }
    Ok(stores)
}

// ---------------------------------------------------------------------
// ElastiCache & EFS
// ---------------------------------------------------------------------

async fn read_elasticache(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let groups = describe_pages(
        ctx,
        region,
        "elasticache",
        ELASTICACHE_VERSION,
        "DescribeReplicationGroups",
        "elasticache:DescribeReplicationGroups",
        "ReplicationGroup",
        "cache list request",
        &[],
        AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION,
    )
    .await?;

    let (items, complete) = match groups {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    note_capped(ctx, "caches", region, complete).await;

    let mut stores = Vec::new();
    for item in items {
        let id = xml_field(&item, "ReplicationGroupId");
        if id.is_empty() {
            continue;
        }
        let arn = {
            let raw = xml_field(&item, "ARN");
            if raw.is_empty() {
                arn_of(
                    ctx,
                    "elasticache",
                    region,
                    &format!("replicationgroup:{id}"),
                )
            } else {
                raw
            }
        };
        let mut store = new_store(
            ctx,
            kind::AWS_ELASTICACHE_CLUSTER,
            id,
            arn,
            Some(region.to_string()),
        );
        let encrypted = read_flag(&xml_field(&item, "AtRestEncryptionEnabled"));
        let in_transit = read_flag(&xml_field(&item, "TransitEncryptionEnabled"));
        let retention = read_number(&xml_field(&item, "SnapshotRetentionLimit"));

        set_fact(&mut store.posture, "encryptedAtRest", encrypted);
        let cmk = customer_key_fact(ctx, region, encrypted, &xml_field(&item, "KmsKeyId")).await;
        set_fact(&mut store.posture, "customerManagedKey", cmk);
        let transit_enforced = if in_transit == Some(true)
            && xml_field(&item, "TransitEncryptionMode").eq_ignore_ascii_case("preferred")
        {
            Some(false)
        } else {
            in_transit
        };
        set_fact(
            &mut store.posture,
            "encryptionInTransitEnforced",
            transit_enforced,
        );
        set_opt_number(&mut store.posture, "backupRetentionDays", retention);
        set_fact(
            &mut store.posture,
            "backupsEnabled",
            retention.map(|r| r > 0.0),
        );
        stores.push(store);
    }
    Ok(stores)
}

async fn read_efs(ctx: &AccountContext<'_>, region: &str) -> Result<Vec<CloudStoreRead>, CallErr> {
    let listed = ctx
        .attempt("elasticfilesystem:DescribeFileSystems", || async {
            let mut file_systems: Vec<Map<String, Value>> = Vec::new();
            let mut marker = String::new();
            let max = AWS_DATA_SECURITY_MAX_ITEMS_PER_REGION;
            for _ in 0..MAX_PAGES {
                let page_size_s = PAGE_SIZE.to_string();
                let mut query: Vec<(&str, &str)> = vec![("MaxItems", &page_size_s)];
                if !marker.is_empty() {
                    query.push(("Marker", &marker));
                }
                let ans = ctx
                    .rest_call(
                        region,
                        "elasticfilesystem",
                        None,
                        Method::GET,
                        "/2015-02-01/file-systems",
                        &query,
                        &[],
                        &[],
                        "file system list request",
                        true,
                    )
                    .await?;
                let parsed: Option<Value> = serde_json::from_slice(&ans.bytes).ok();
                if let Some(arr) = parsed
                    .as_ref()
                    .and_then(|j| j.get("FileSystems"))
                    .and_then(Value::as_array)
                {
                    for raw in arr {
                        if let Some(obj) = raw.as_object() {
                            file_systems.push(obj.clone());
                        }
                    }
                }
                let next = parsed
                    .as_ref()
                    .map(|j| json_text(j.get("NextMarker")))
                    .unwrap_or_default();
                if next.is_empty() || next == marker {
                    let complete = file_systems.len() <= max;
                    file_systems.truncate(max);
                    return Ok((file_systems, complete));
                }
                if file_systems.len() >= max {
                    file_systems.truncate(max);
                    return Ok((file_systems, false));
                }
                marker = next;
            }
            file_systems.truncate(max);
            Ok((file_systems, false))
        })
        .await?;

    let (file_systems, complete) = match listed {
        Ok(v) => v,
        Err(_) => {
            ctx.notes.mark_incomplete().await;
            return Ok(Vec::new());
        }
    };
    note_capped(ctx, "file systems", region, complete).await;

    let mut stores = Vec::new();
    for fs in file_systems {
        let id = json_text(fs.get("FileSystemId"));
        if id.is_empty() {
            continue;
        }
        let name = {
            let n = json_text(fs.get("Name"));
            if n.is_empty() {
                id.clone()
            } else {
                n
            }
        };
        let arn = {
            let a = json_text(fs.get("FileSystemArn"));
            if a.is_empty() {
                arn_of(
                    ctx,
                    "elasticfilesystem",
                    region,
                    &format!("file-system/{id}"),
                )
            } else {
                a
            }
        };
        let mut store = new_store(
            ctx,
            kind::AWS_EFS_FILE_SYSTEM,
            name,
            arn,
            Some(region.to_string()),
        );
        let encrypted = json_flag(fs.get("Encrypted"));
        set_fact(&mut store.posture, "encryptedAtRest", encrypted);
        let cmk = customer_key_fact(ctx, region, encrypted, &json_text(fs.get("KmsKeyId"))).await;
        set_fact(&mut store.posture, "customerManagedKey", cmk);
        store.size_in_bytes = fs
            .get("SizeInBytes")
            .and_then(Value::as_object)
            .and_then(|o| json_number(o.get("Value")))
            .map(|n| n as i64);
        store.tags = read_json_tag_set(fs.get("Tags"));
        stores.push(store);
    }
    Ok(stores)
}

async fn read_region(
    ctx: &AccountContext<'_>,
    region: &str,
) -> Result<Vec<CloudStoreRead>, CallErr> {
    let mut stores = Vec::new();
    stores.extend(read_rds(ctx, region).await?);
    stores.extend(read_dynamodb(ctx, region).await?);
    stores.extend(read_redshift(ctx, region).await?);
    stores.extend(read_opensearch(ctx, region).await?);
    stores.extend(read_elasticache(ctx, region).await?);
    stores.extend(read_efs(ctx, region).await?);
    Ok(stores)
}

// ---------------------------------------------------------------------
// IAM Access & Credential Report
// ---------------------------------------------------------------------

async fn read_iam_authorization(
    ctx: &AccountContext<'_>,
) -> Result<Option<IamAuthorization>, CallErr> {
    let listed = ctx
        .attempt("iam:GetAccountAuthorizationDetails", || async {
            let mut pages = Vec::new();
            let mut marker = String::new();
            for _ in 0..MAX_IAM_PAGES {
                let mut fields: Vec<(&str, String)> = vec![
                    ("Action", "GetAccountAuthorizationDetails".to_string()),
                    ("MaxItems", IAM_PAGE_SIZE.to_string()),
                ];
                let filter_keys = [
                    "Filter.member.1",
                    "Filter.member.2",
                    "Filter.member.3",
                    "Filter.member.4",
                    "Filter.member.5",
                ];
                for (key, val) in filter_keys.iter().zip(IAM_LISTING_FILTERS.iter()) {
                    fields.push((key, (*val).to_string()));
                }
                if !marker.is_empty() {
                    fields.push(("Marker", marker.clone()));
                }
                let text = ctx
                    .iam_call(&fields, "identity and policy list request", true)
                    .await?;
                let next = read_tag(&text, "Marker");
                let truncated = read_tag(&text, "IsTruncated").eq_ignore_ascii_case("true");
                pages.push(text);
                if !truncated || next.is_empty() || next == marker {
                    return Ok((pages, true));
                }
                marker = next;
            }
            Ok((pages, false))
        })
        .await?;

    let Ok((pages, complete)) = listed else {
        return Ok(None);
    };

    let auth = read_authorization_details(&pages, ctx.now, complete);
    if !auth.complete {
        ctx.notes
            .note(
                "The account has more identities and policies than one read lists: the access of the ones listed first was read."
                    .to_string(),
            )
            .await;
    }
    if !auth.unread_policy_arns.is_empty() {
        let count = auth.unread_policy_arns.len();
        let sample = auth
            .unread_policy_arns
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        ctx.notes
            .note(format!(
                "IAM did not return the documents of {count} attached managed {} ({sample}): what they grant is not counted.",
                if count == 1 { "policy" } else { "policies" }
            ))
            .await;
    }
    Ok(Some(auth))
}

async fn read_user_uses(
    ctx: &AccountContext<'_>,
) -> Result<Option<HashMap<String, CredentialReportUse>>, CallErr> {
    let ready = ctx
        .attempt("iam:GenerateCredentialReport", || async {
            for tries in 0..CREDENTIAL_REPORT_ATTEMPTS {
                let text = ctx
                    .iam_call(
                        &[("Action", "GenerateCredentialReport".to_string())],
                        "credential report request",
                        true,
                    )
                    .await?;
                if read_tag(&text, "State").eq_ignore_ascii_case("COMPLETE") {
                    return Ok(true);
                }
                if tries + 1 < CREDENTIAL_REPORT_ATTEMPTS && ctx.credential_report_wait_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(ctx.credential_report_wait_ms)).await;
                }
            }
            Ok(false)
        })
        .await?;

    if !matches!(ready, Ok(true)) {
        return Ok(None);
    }

    let report = ctx
        .attempt("iam:GetCredentialReport", || async {
            let text = ctx
                .iam_call(
                    &[("Action", "GetCredentialReport".to_string())],
                    "credential report download",
                    true,
                )
                .await?;
            let encoded = read_tag(&text, "Content");
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded.trim())
                .unwrap_or_default();
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        })
        .await?;

    Ok(report.ok().map(|csv| read_credential_report(&csv, ctx.now)))
}

fn account_of_principal(principal: &str) -> &str {
    if is_account_id(principal) {
        return principal;
    }
    let account = principal.split(':').nth(4).unwrap_or("");
    if is_account_id(account) {
        account
    } else {
        ""
    }
}

async fn read_iam_access(
    ctx: &AccountContext<'_>,
    stores: &mut [CloudStoreRead],
) -> Result<(), CallErr> {
    let targets: Vec<IamStoreTarget> = stores
        .iter()
        .filter(|s| IAM_READ_STORE_KINDS.contains(&s.kind))
        .map(|s| IamStoreTarget {
            kind: s.kind,
            arn: s.provider_resource_id.clone(),
        })
        .collect();
    if targets.is_empty() || ctx.budget.is_spent() {
        return Ok(());
    }

    let Some(auth) = read_iam_authorization(ctx).await? else {
        return Ok(());
    };
    let has_users = auth
        .identities
        .iter()
        .any(|id| id.kind == IamIdentityKind::User);
    let user_uses = if has_users {
        read_user_uses(ctx).await?
    } else {
        None
    };

    let access_map = build_iam_access_entries(
        &auth,
        &targets,
        |acc| ctx.internal.contains(acc),
        user_uses.as_ref(),
        ctx.now,
    );
    let identities: HashMap<&str, &IamIdentity> = auth
        .identities
        .iter()
        .map(|id| (id.arn.as_str(), id))
        .collect();

    for store in stores.iter_mut() {
        for entry in &mut store.access {
            if entry.last_used_at.is_some() {
                continue;
            }
            let Some(identity) = identities.get(entry.principal.as_str()) else {
                continue;
            };
            let user_use = if identity.kind == IamIdentityKind::User {
                user_uses.as_ref().and_then(|m| m.get(&identity.arn))
            } else {
                None
            };
            let last_used_at = if identity.kind == IamIdentityKind::User {
                user_use.and_then(|u| u.last_used_at)
            } else {
                identity.last_used_at
            };
            let has_no_recorded_use = if identity.kind == IamIdentityKind::User {
                user_use.is_some_and(|u| u.has_no_recorded_use)
            } else {
                identity.has_no_recorded_use
            };
            entry.last_used_at = last_used_at;
            entry.is_unused = match last_used_at {
                Some(ts) => is_access_unused(ts, ctx.now),
                None => has_no_recorded_use,
            };
        }

        let Some(found) = access_map.get(&store.provider_resource_id) else {
            continue;
        };
        for entry in &found.entries {
            add_access(store, entry.clone());
        }
        if found.left_out > 0 {
            add_store_warning(
                store,
                format!(
                    "{} more {} it through IAM: the {MAX_IAM_ENTRIES_PER_STORE} with the most access are listed.",
                    found.left_out,
                    if found.left_out == 1 {
                        "identity reaches"
                    } else {
                        "identities reach"
                    }
                ),
            );
        }

        let outside: Vec<String> = found
            .entries
            .iter()
            .filter(|e| e.is_external && !e.is_public)
            .map(|e| {
                let acc = account_of_principal(&e.principal);
                if acc.is_empty() {
                    e.principal.clone()
                } else {
                    acc.to_string()
                }
            })
            .collect();
        if !outside.is_empty() {
            let mut merged: Vec<String> = store
                .posture
                .get("sharedWithExternal")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            merged.extend(outside);
            set_string_list(
                &mut store.posture,
                "sharedWithExternal",
                Some(unique_sorted(merged)),
            );
        }

        let open: Vec<&AccessEntry> = found.entries.iter().filter(|e| e.is_public).collect();
        if !open.is_empty() {
            set_fact(&mut store.posture, "publicRead", Some(true));
            if open.iter().any(|e| e.access_level != level::READ) {
                set_fact(&mut store.posture, "publicWrite", Some(true));
            }
            let reason = format!(
                "Any AWS account can assume a role whose IAM policy reaches it ({})",
                open[0].granted_via
            );
            let combined = match store.posture.get("publicReason").and_then(Value::as_str) {
                Some(existing) if !existing.is_empty() => {
                    let trimmed = existing.strip_suffix('.').unwrap_or(existing);
                    format!("{trimmed}; {reason}.")
                }
                _ => format!("{reason}."),
            };
            store
                .posture
                .insert("publicReason".to_string(), Value::String(combined));
        }
    }
    Ok(())
}

async fn read_account(ctx: &AccountContext<'_>) -> Result<Vec<CloudStoreRead>, CallErr> {
    let mut stores = read_s3(ctx).await?;
    let regions = ctx.regions.clone();
    let outcomes: Vec<(String, Result<Vec<CloudStoreRead>, CallErr>)> = stream::iter(regions)
        .map(|region| async move {
            let res = read_region(ctx, &region).await;
            (region, res)
        })
        .buffer_unordered(REGION_CONCURRENCY)
        .collect()
        .await;

    let mut not_enabled = Vec::new();
    for (region, outcome) in outcomes {
        match outcome {
            Ok(region_stores) => stores.extend(region_stores),
            Err(CallErr::BudgetSpent) => {
                ctx.notes.mark_budget_spent().await;
            }
            Err(err) => {
                if err.is_authentication() {
                    if region == ctx.home_region {
                        return Err(err);
                    }
                    if !ctx.reached.lock().await.contains(&region) {
                        not_enabled.push(region);
                        continue;
                    }
                }
                ctx.notes.mark_incomplete().await;
                ctx.notes
                    .note(format!(
                        "Could not read the data stores in {region}: {}",
                        err.message()
                    ))
                    .await;
            }
        }
    }

    if ctx.regions_named && !not_enabled.is_empty() {
        ctx.notes
            .note(format!(
                "Could not read {}: the Region is not enabled for the account.",
                not_enabled.join(", ")
            ))
            .await;
    }

    read_iam_access(ctx, &mut stores).await?;
    Ok(stores)
}

fn clean_regions(regions: &[String]) -> Vec<String> {
    unique_in_order(
        regions
            .iter()
            .map(|r| r.trim().to_lowercase())
            .filter(|r| is_aws_region(r)),
    )
}

fn configured_regions(settings: &ConnectionSettings) -> Vec<String> {
    match settings.config.get("regions") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        Some(Value::String(s)) => s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

struct AccountToRead {
    id: String,
    name: String,
    credentials: Option<AwsKeys>,
}

/// Reads every data store of an AWS connection's accounts for Data Security
/// (`readAwsDataSecurity`).
pub async fn read_aws_data_security(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    options: AwsDataSecurityReadOptions<'_>,
) -> Result<CloudDataSecurityReadResult, CloudError> {
    let default_budget = ReadBudget::new(
        DEFAULT_MAX_REQUESTS,
        Duration::from_secs(DEFAULT_MAX_DURATION_SECS),
    );
    let budget = options.budget.unwrap_or(&default_budget);

    let named = match options.regions.as_deref() {
        Some(list) if !list.is_empty() => clean_regions(list),
        _ => clean_regions(&configured_regions(settings)),
    };
    let home_region = if named.is_empty() {
        sts_region(settings).to_string()
    } else {
        named[0].clone()
    };
    let is_org = is_organization(settings);
    let scope = get_aws_read_account_scope(settings, options.account_ids.as_deref());

    let own_call = sign_in(clouds, settings, &home_region, "").await?;
    let subject = own_call.subject();
    let own_keys = own_call.keys().clone();

    let mut result = CloudDataSecurityReadResult {
        stores: Vec::new(),
        warnings: Vec::new(),
        complete: true,
    };
    let mut accounts: Vec<AccountToRead> = Vec::new();
    let mut not_listed: Option<(bool, String)> = None;

    if is_org {
        match list_organization_accounts(clouds, &own_keys, &home_region, budget).await {
            Ok(listed) => {
                if let Some(too_many) = organization_limit_warning(listed.len(), "accounts") {
                    if scope.is_none() {
                        result.warnings.push(too_many);
                        result.complete = false;
                    }
                }
                for (id, name) in listed.into_iter().take(CLOUD_MAX_ORGANIZATION_ACCOUNTS) {
                    accounts.push(AccountToRead {
                        id,
                        name,
                        credentials: None,
                    });
                }
            }
            Err(ReadError::BudgetSpent) => {
                result.complete = false;
                result.warnings.push(
                    "The read reached its limit for this run before every data store was read."
                        .to_string(),
                );
                return Ok(result);
            }
            Err(ReadError::Cloud(err)) => {
                if err.kind == FailureKind::Authentication {
                    return Err(err);
                }
                result.complete = false;
                not_listed = Some((err.kind == FailureKind::Permission, shorten(&err.message)));
            }
        }
    }

    if accounts.is_empty() {
        if !budget.take() {
            result.complete = false;
            result.warnings.push(
                "The read reached its limit for this run before every data store was read."
                    .to_string(),
            );
            return Ok(result);
        }
        let identity = caller_identity(clouds, &own_keys, &home_region).await?;
        accounts.push(AccountToRead {
            id: identity.account,
            name: String::new(),
            credentials: Some(own_keys),
        });
    }

    let internal: HashSet<String> = options
        .connected_account_ids
        .into_iter()
        .chain(accounts.iter().map(|a| a.id.clone()))
        .map(|a| a.trim().to_string())
        .filter(|a| is_account_id(a))
        .collect();

    let to_read: Vec<AccountToRead> = if let Some(ref scope_ids) = scope {
        accounts
            .into_iter()
            .filter(|a| scope_ids.contains(&a.id.trim().to_string()))
            .collect()
    } else {
        accounts
    };

    if let Some((is_refused, reason)) = not_listed {
        let instead = if !to_read.is_empty() {
            "only the management account was read"
        } else {
            "the accounts whose changes made this read due were not read"
        };
        result.warnings.push(if is_refused {
            format!(
                "{subject} may not call organizations:ListAccounts: {instead}. Run the setup command again to allow it."
            )
        } else {
            format!("Could not list the organization's accounts ({reason}): {instead}.")
        });
    }

    let read_at = options.now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let partition = aws_partition(&home_region);
    let account_regions: Vec<String> = if named.is_empty() {
        AWS_DEFAULT_REGIONS
            .iter()
            .map(|r| (*r).to_string())
            .collect()
    } else {
        named.clone()
    };
    let wait_ms = options
        .credential_report_wait_ms
        .unwrap_or(CREDENTIAL_REPORT_WAIT_MS);

    for account in to_read {
        let label = if account.name.is_empty() {
            account.id.clone()
        } else {
            account.name.clone()
        };
        if budget.is_spent() {
            result.complete = false;
            result.warnings.push(
                "The read reached its limit for this run before every data store was read."
                    .to_string(),
            );
            break;
        }

        let credentials = match account.credentials {
            Some(keys) => keys,
            None => match sign_in(clouds, settings, &home_region, &account.id).await {
                Ok(call) => call.keys().clone(),
                Err(err) => {
                    result.complete = false;
                    let msg = if matches!(
                        err.kind,
                        FailureKind::Authentication | FailureKind::Permission
                    ) {
                        format!(
                            "Could not sign in to {label} ({}): its role is not there yet, or does not trust this OneUptime. The setup command's StackSet adds it to every account.",
                            account.id
                        )
                    } else {
                        format!(
                            "Could not read {label} ({}): {}",
                            account.id,
                            shorten(&err.message)
                        )
                    };
                    result.warnings.push(msg);
                    continue;
                }
            },
        };

        let ctx = AccountContext {
            clouds,
            account_id: account.id.clone(),
            partition,
            home_region: home_region.clone(),
            read_at: read_at.clone(),
            now: options.now,
            credentials,
            budget,
            internal: internal.clone(),
            regions: account_regions.clone(),
            regions_named: !named.is_empty(),
            notes: AccountNotes::new(subject),
            managed_keys: Mutex::new(HashMap::new()),
            reached: Mutex::new(HashSet::new()),
            credential_report_wait_ms: wait_ms,
        };

        match read_account(&ctx).await {
            Ok(stores) => result.stores.extend(stores),
            Err(CallErr::Cloud(err)) => {
                if !is_org {
                    return Err(err);
                }
                result.complete = false;
                result.warnings.push(format!(
                    "Could not read {label} ({}): {}",
                    account.id,
                    shorten(&err.message)
                ));
                continue;
            }
            Err(CallErr::BudgetSpent) => {
                ctx.notes.mark_budget_spent().await;
            }
        }

        let (account_warnings, account_complete) = ctx.notes.finish().await;
        let prefix = if is_org {
            format!("{label}: ")
        } else {
            String::new()
        };
        for w in account_warnings {
            result.warnings.push(format!("{prefix}{w}"));
        }
        if !account_complete {
            result.complete = false;
        }
    }

    result.warnings = unique_in_order(result.warnings)
        .into_iter()
        .take(MAX_WARNINGS)
        .collect();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tls_security_policy_versions() {
        assert_eq!(tls_of_policy("Policy-Min-TLS-1-2-2019-07"), "1.2");
        assert_eq!(tls_of_policy("Policy-Min-TLS-1-0-2019-07"), "1.0");
        assert_eq!(tls_of_policy("no-version"), "");
    }

    #[test]
    fn analyzes_s3_policy_for_public_external_and_tls() {
        let policy = r#"{
            "Version": "2012-10-17",
            "Statement": [
                {
                    "Effect": "Allow",
                    "Principal": "*",
                    "Action": "s3:GetObject",
                    "Resource": "arn:aws:s3:::demo/*"
                },
                {
                    "Effect": "Allow",
                    "Principal": { "AWS": "arn:aws:iam::999988887777:root" },
                    "Action": ["s3:PutObject"],
                    "Resource": "arn:aws:s3:::demo/*"
                },
                {
                    "Effect": "Deny",
                    "Principal": "*",
                    "Action": "s3:*",
                    "Resource": "arn:aws:s3:::demo/*",
                    "Condition": { "Bool": { "aws:SecureTransport": "false" } }
                }
            ]
        }"#;
        let parsed = analyze_policy(
            policy,
            &S3_POLICY_ACTIONS,
            "The bucket policy",
            |acc| acc != "111122223333",
            None,
        );
        let parsed = parsed.unwrap_or_default();
        assert!(parsed.public_read);
        assert!(!parsed.public_write);
        assert!(parsed.secure_transport_denied);
        assert_eq!(external_principals(&parsed.grants), vec!["999988887777"]);
    }
}
