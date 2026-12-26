//! Amazon Web Services configuration and IAM access reader for Data Security (Node's
//! `Server/Utils/DataSecurity/Cloud/Aws/AwsDataSecurityReader.ts` at `9d77202ce4e`).

mod account;
mod s3;
mod stores;
#[cfg(test)]
mod tests;

pub use account::read_aws_data_security;

use crate::data_security::access::{level, AccessEntry, UnreadAccess};
use crate::data_security::cloud::aws_policy::{
    covers_any, describe_principal, has_restricting_condition, is_account_id, policy_values,
    read_principals, PolicyPrincipalKind,
};
use crate::data_security::cloud::{
    add_posture_warning, principal_type, shorten, unique_sorted, MAX_STORE_WARNINGS,
};
use crate::data_security::discovery::CloudStoreRead;
use crate::data_security::posture::tls_version_number;
use crate::data_security::response::aws::is_aws_region;
use chrono::{DateTime, Utc};
use ou_domain_core::cloud_costs::records::ReadBudget;
use ou_domain_core::cloud_savings::aws::{
    aws_refusal_cause_of, is_organization, send_aws_json, send_aws_query, send_aws_rest, AwsKeys,
    AwsRefusalCause, AwsRestAnswer,
};
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::xml::{read_child, read_tag, read_tags};
use parking_lot::Mutex as SyncMutex;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tokio::sync::{watch, Mutex};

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

pub(super) const REGION_CONCURRENCY: usize = 4;
pub(super) const BUCKET_CONCURRENCY: usize = 6;
pub(super) const MAX_BUCKET_PAGES: usize = 10;
pub(super) const MAX_PAGES: usize = 20;
pub(super) const PAGE_SIZE: usize = 100;
pub(super) const MAX_KMS_PAGES: usize = 10;
pub(super) const OPENSEARCH_DESCRIBE_BATCH: usize = 5;
pub(super) const CREDENTIAL_REPORT_WAIT_MS: u64 = 2000;

pub(super) const RDS_VERSION: &str = "2014-10-31";
pub(super) const REDSHIFT_VERSION: &str = "2012-12-01";
pub(super) const ELASTICACHE_VERSION: &str = "2015-02-02";
pub(super) const IAM_VERSION: &str = "2010-05-08";

pub(super) const IAM_LISTING_FILTERS: &[&str] = &[
    "User",
    "Role",
    "Group",
    "LocalManagedPolicy",
    "AWSManagedPolicy",
];

pub(super) const S3_NOT_SET_CODES: &[&str] = &[
    "NoSuchBucketPolicy",
    "NoSuchPublicAccessBlockConfiguration",
    "ServerSideEncryptionConfigurationNotFoundError",
    "NoSuchTagSet",
    "ReplicationConfigurationNotFoundError",
    "OwnershipControlsNotFoundError",
];

pub(super) const S3_REDIRECT_CODES: &[&str] = &[
    "PermanentRedirect",
    "TemporaryRedirect",
    "AuthorizationHeaderMalformed",
    "IllegalLocationConstraintException",
];

pub(super) const BUCKET_PARTS: &[(&str, &str)] = &[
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

pub(super) const ALL_USERS_SUFFIX: &str = "/global/AllUsers";
pub(super) const AUTHENTICATED_USERS_SUFFIX: &str = "/global/AuthenticatedUsers";
pub(super) const LOG_DELIVERY_SUFFIX: &str = "/s3/LogDelivery";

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
pub(super) enum CallErr {
    Cloud(CloudError),
    BudgetSpent,
}

impl CallErr {
    pub(super) fn is_authentication(&self) -> bool {
        matches!(
            self,
            Self::Cloud(CloudError {
                kind: FailureKind::Authentication,
                ..
            })
        )
    }

    pub(super) fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::Cloud(CloudError {
                kind: FailureKind::Permission,
                ..
            })
        )
    }

    pub(super) fn refusal_cause(&self) -> AwsRefusalCause {
        match self {
            Self::Cloud(err) if err.kind == FailureKind::Permission => {
                aws_refusal_cause_of(&err.body)
            }
            _ => AwsRefusalCause::Unknown,
        }
    }

    pub(super) fn message(&self) -> String {
        match self {
            Self::Cloud(err) => shorten(&err.message),
            Self::BudgetSpent => "The read reached its limit of requests or time.".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnreadWhy {
    Refused,
    Failed,
    Budget,
}

#[derive(Debug, Clone)]
pub(super) struct Unread {
    pub(super) why: UnreadWhy,
    pub(super) message: String,
}

pub(super) type Answer<T> = Result<T, Unread>;

#[derive(Default)]
pub(super) struct NotesState {
    pub(super) budget_spent: bool,
    pub(super) incomplete: bool,
    pub(super) refused: BTreeSet<String>,
    pub(super) failed: BTreeMap<String, (usize, String)>,
    pub(super) lines: Vec<String>,
    pub(super) refused_for_account: HashMap<String, CallErr>,
    pub(super) first_asks: HashMap<String, watch::Sender<bool>>,
    pub(super) answered: HashSet<String>,
}

/// Ensures an in-flight first ask always removes its slot from `first_asks` and wakes waiting
/// tasks even if the caller's future is dropped/cancelled mid-request.
struct InFlightAskGuard<'a> {
    state: &'a SyncMutex<NotesState>,
    action: String,
    tx: Option<watch::Sender<bool>>,
}

impl InFlightAskGuard<'_> {
    fn finish<T>(mut self, outcome: &Result<T, CallErr>) {
        let tx = {
            let mut guard = self.state.lock();
            match outcome {
                Ok(_) => {
                    guard.answered.insert(self.action.clone());
                }
                Err(err) => {
                    if err.refusal_cause() == AwsRefusalCause::NoIdentityPolicyAllows {
                        guard
                            .refused_for_account
                            .insert(self.action.clone(), err.clone());
                    } else {
                        guard.answered.insert(self.action.clone());
                    }
                }
            }
            guard.first_asks.remove(&self.action);
            self.tx.take()
        };
        if let Some(tx) = tx {
            let _ = tx.send(true);
        }
    }
}

impl Drop for InFlightAskGuard<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let mut guard = self.state.lock();
            guard.first_asks.remove(&self.action);
            drop(guard);
            let _ = tx.send(true);
        }
    }
}

/// Tracks account-level warnings and caches `NoIdentityPolicyAllows` refusals (`#10427`).
pub(super) struct AccountNotes {
    pub(super) subject: &'static str,
    pub(super) state: SyncMutex<NotesState>,
}

impl AccountNotes {
    pub(super) fn new(subject: &'static str) -> Self {
        Self {
            subject,
            state: SyncMutex::new(NotesState::default()),
        }
    }

    pub(super) async fn ask<T, F, Fut>(&self, action: &str, call: F) -> Result<T, CallErr>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, CallErr>>,
    {
        let inflight = loop {
            enum AskAction {
                CachedRefusal(CallErr),
                RunDirect,
                Wait(watch::Receiver<bool>),
                Lead(watch::Sender<bool>),
            }

            let step = {
                let mut guard = self.state.lock();
                if let Some(err) = guard.refused_for_account.get(action) {
                    AskAction::CachedRefusal(err.clone())
                } else if guard.answered.contains(action) {
                    AskAction::RunDirect
                } else if let Some(existing) = guard.first_asks.get(action) {
                    AskAction::Wait(existing.subscribe())
                } else {
                    let (tx, _rx) = watch::channel(false);
                    guard.first_asks.insert(action.to_string(), tx.clone());
                    AskAction::Lead(tx)
                }
            };

            match step {
                AskAction::CachedRefusal(err) => return Err(err),
                AskAction::RunDirect => return call().await,
                AskAction::Wait(mut rx) => {
                    // `watch` keeps sticky completion state (`true`) and unblocks immediately if
                    // the sender was already completed or dropped before `wait_for` starts.
                    let _ = rx.wait_for(|&done| done).await;
                }
                AskAction::Lead(tx) => {
                    break InFlightAskGuard {
                        state: &self.state,
                        action: action.to_string(),
                        tx: Some(tx),
                    };
                }
            }
        };

        let outcome = call().await;
        inflight.finish(&outcome);
        outcome
    }

    pub(super) async fn unread(
        &self,
        action: &str,
        error: &CallErr,
        tolerate_authentication: bool,
    ) -> Result<Unread, CallErr> {
        if matches!(error, CallErr::BudgetSpent) {
            let mut guard = self.state.lock();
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
            let mut guard = self.state.lock();
            guard.refused.insert(action.to_string());
            return Ok(Unread {
                why: UnreadWhy::Refused,
                message: error.message(),
            });
        }
        let message = error.message();
        let mut guard = self.state.lock();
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

    pub(super) async fn note(&self, line: String) {
        let mut guard = self.state.lock();
        if !guard.lines.contains(&line) {
            guard.lines.push(line);
        }
    }

    pub(super) async fn mark_incomplete(&self) {
        let mut guard = self.state.lock();
        guard.incomplete = true;
    }

    pub(super) async fn mark_budget_spent(&self) {
        let mut guard = self.state.lock();
        guard.budget_spent = true;
    }

    pub(super) fn describe(&self, unread: &Unread, action: &str) -> String {
        match unread.why {
            UnreadWhy::Refused => format!("{} may not call {action}.", self.subject),
            UnreadWhy::Budget => format!("The read reached its limit before {action} was read."),
            UnreadWhy::Failed => format!("Could not read {action}: {}", unread.message),
        }
    }

    pub(super) async fn finish(&self) -> (Vec<String>, bool) {
        let guard = self.state.lock();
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

pub(super) struct AccountContext<'a> {
    pub(super) clouds: &'a Clouds,
    pub(super) account_id: String,
    pub(super) partition: &'static str,
    pub(super) home_region: String,
    pub(super) read_at: String,
    pub(super) now: DateTime<Utc>,
    pub(super) credentials: AwsKeys,
    pub(super) budget: &'a ReadBudget,
    pub(super) internal: HashSet<String>,
    pub(super) regions: Vec<String>,
    pub(super) regions_named: bool,
    pub(super) notes: AccountNotes,
    pub(super) managed_keys: Mutex<HashMap<String, Option<HashSet<String>>>>,
    pub(super) reached: Mutex<HashSet<String>>,
    pub(super) credential_report_wait_ms: u64,
}

impl<'a> AccountContext<'a> {
    pub(super) async fn attempt<T, F, Fut>(
        &self,
        action: &str,
        call: F,
    ) -> Result<Answer<T>, CallErr>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, CallErr>>,
    {
        match self.notes.ask(action, call).await {
            Ok(value) => Ok(Ok(value)),
            Err(err) => Ok(Err(self.notes.unread(action, &err, false).await?)),
        }
    }

    pub(super) async fn query_call(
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

    pub(super) async fn json_call(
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
    pub(super) async fn rest_call(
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

    pub(super) async fn iam_call(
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

pub(super) fn aws_partition(region: &str) -> &'static str {
    let lower = region.to_lowercase();
    if lower.starts_with("us-gov-") {
        "aws-us-gov"
    } else if lower.starts_with("cn-") {
        "aws-cn"
    } else {
        "aws"
    }
}

pub(super) fn iam_signing_region(partition: &str) -> &'static str {
    match partition {
        "aws-us-gov" => "us-gov-west-1",
        "aws-cn" => "cn-north-1",
        _ => "us-east-1",
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn describe_pages(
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

pub(super) fn new_store(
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
        tags: None,
        posture,
        access: Vec::new(),
        unread_access: UnreadAccess::default(),
        size_in_bytes: None,
        object_count: None,
        last_activity_at: None,
    }
}

pub(super) fn add_store_warning(store: &mut CloudStoreRead, line: String) {
    add_posture_warning(&mut store.posture, line, Some(MAX_STORE_WARNINGS));
}

pub(super) fn add_access(store: &mut CloudStoreRead, entry: AccessEntry) {
    let key = entry.key();
    if !store.access.iter().any(|existing| existing.key() == key) {
        store.access.push(entry);
    }
}

pub(super) fn public_entry(
    granted_via: String,
    access_level: &'static str,
    principal: &str,
) -> AccessEntry {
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

pub(super) fn xml_field(block: &str, tag: &str) -> String {
    read_child(block, tag)
}

pub(super) fn xml_first(xml: &str, tag: &str) -> String {
    read_tag(xml, tag)
}

pub(super) fn read_flag(text: &str) -> Option<bool> {
    match text.trim().to_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

pub(super) fn read_number(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
}

pub(super) fn json_flag(val: Option<&Value>) -> Option<bool> {
    val.and_then(Value::as_bool)
}

pub(super) fn json_number(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64).filter(|v| v.is_finite())
}

pub(super) fn json_text(val: Option<&Value>) -> String {
    val.and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub(super) fn read_xml_tag_set(xml: &str) -> Map<String, Value> {
    let mut tags = Map::new();
    for tag in read_tags(xml, "Tag") {
        let key = xml_field(&tag, "Key");
        if !key.is_empty() {
            tags.insert(key, Value::String(xml_field(&tag, "Value")));
        }
    }
    tags
}

pub(super) fn read_json_tag_set(val: Option<&Value>) -> Map<String, Value> {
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

pub(super) fn arn_of(
    ctx: &AccountContext<'_>,
    service: &str,
    region: &str,
    resource: &str,
) -> String {
    format!(
        "arn:{}:{}:{}:{}:{}",
        ctx.partition, service, region, ctx.account_id, resource
    )
}

pub(super) fn arn_region(arn: &str) -> &str {
    let parts: Vec<&str> = arn.split(':').collect();
    if parts.first() == Some(&"arn") && parts.len() > 4 {
        parts[3]
    } else {
        ""
    }
}

pub(super) fn other_regions(region: &str, arns: &[String]) -> Vec<String> {
    unique_sorted(
        arns.iter()
            .map(|arn| arn_region(arn))
            .filter(|other| !other.is_empty() && *other != region && is_aws_region(other))
            .map(str::to_string),
    )
}

pub(super) fn set_opt_number(posture: &mut Map<String, Value>, key: &str, val: Option<f64>) {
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

pub(super) async fn get_aws_managed_key_ids(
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

pub(super) fn key_id_of(reference: &str) -> &str {
    if let Some(idx) = reference.find(":key/") {
        &reference[idx + 5..]
    } else if let Some(rest) = reference.strip_prefix("key/") {
        rest
    } else {
        reference
    }
}

pub(super) async fn is_customer_managed_key(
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

pub(super) async fn customer_key_fact(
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

pub(super) struct PolicyActions {
    pub(super) read: &'static [&'static str],
    pub(super) write: &'static [&'static str],
    pub(super) admin: &'static [&'static str],
}

pub(super) const S3_POLICY_ACTIONS: PolicyActions = PolicyActions {
    read: &["s3:GetObject", "s3:ListBucket"],
    write: &["s3:PutObject", "s3:DeleteObject"],
    admin: &["s3:PutBucketPolicy", "s3:PutBucketAcl", "s3:DeleteBucket"],
};

pub(super) const OPENSEARCH_POLICY_ACTIONS: PolicyActions = PolicyActions {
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
pub(super) struct PolicyGrant {
    pub(super) principal: String,
    pub(super) principal_name: Option<String>,
    pub(super) principal_type: &'static str,
    pub(super) account_id: String,
    pub(super) is_public: bool,
    pub(super) is_external: bool,
    pub(super) access_level: &'static str,
}

#[derive(Debug, Clone, Default)]
pub(super) struct PolicyAnalysis {
    pub(super) grants: Vec<PolicyGrant>,
    pub(super) public_read: bool,
    pub(super) public_write: bool,
    pub(super) public_reason: String,
    pub(super) secure_transport_denied: bool,
    pub(super) minimum_tls_version: String,
}

pub(super) fn analyze_policy(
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

pub(super) fn external_principals(grants: &[PolicyGrant]) -> Vec<String> {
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

pub(super) fn grant_entry(grant: &PolicyGrant, granted_via: &str) -> AccessEntry {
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
