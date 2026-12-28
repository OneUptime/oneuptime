//! AWS WAFv2 blocklist IP sets and web ACL rules (`AwsWaf.ts` + `AwsWafBlocklist.ts`).

use super::types::{
    aws_waf_blocklist_sets, from_aws_waf_address, get_aws_waf_sample_client_address,
    pick_aws_waf_priorities, plan_aws_waf_rules, without_aws_waf_rules, AwsWafArn,
    AwsWafBlocklistSetSpec, AwsWafRuleNames, AwsWafRulePlan, AwsWafScope, AwsWafSetRef,
    ClientAddress, CloudWafStatus, AWS_WAF_BLOCKLIST_SET_DESCRIPTION, AWS_WAF_IP_SET_MAX_ADDRESSES,
};
use crate::security_data_hooks::security_block_rules::Action;
use chrono::{DateTime, Utc};
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WAF_SERVICE: &str = "wafv2";
const WAF_TARGET_PREFIX: &str = "AWSWAF_20190729";
const PROVIDER_TITLE: &str = "AWS WAF";
const MAX_LIST_PAGES: usize = 20;
const LIST_PAGE_SIZE: usize = 100;
/// Retries after `WAFOptimisticLockException` (`AWS_WAF_LOCK_ATTEMPTS`).
pub const AWS_WAF_LOCK_ATTEMPTS: usize = 3;
/// Wait after `WAFUnavailableEntityException` in production (`AWS_WAF_UNAVAILABLE_WAIT_MS`).
const AWS_WAF_UNAVAILABLE_WAIT: Duration = Duration::from_secs(5);
const AWS_WAF_UNAVAILABLE_ATTEMPTS: usize = 3;
/// Spacing between same-kind writes in production (`AWS_WAF_WRITE_SPACING_MS`).
const AWS_WAF_WRITE_SPACING: Duration = Duration::from_millis(1100);

const WRITE_OPERATIONS: &[&str] = &["CreateIPSet", "UpdateIPSet", "DeleteIPSet", "UpdateWebACL"];

const READ_ONLY_WEB_ACL_MEMBERS: &[&str] = &[
    "ARN",
    "Capacity",
    "LabelNamespace",
    "ManagedByFirewallManager",
    "PreProcessFirewallManagerRuleGroups",
    "PostProcessFirewallManagerRuleGroups",
    "RetrofittedByFirewallManager",
];

/// AWS WAF error codes acted on by the blocklist (`AwsWafErrorCode`).
pub mod error_codes {
    /// Lock token went stale.
    pub const OPTIMISTIC_LOCK: &str = "WAFOptimisticLockException";
    /// Account / IP set / web ACL capacity limits exceeded.
    pub const LIMITS_EXCEEDED: &str = "WAFLimitsExceededException";
    /// Item was deleted.
    pub const NONEXISTENT: &str = "WAFNonexistentItemException";
    /// Item already exists.
    pub const DUPLICATE: &str = "WAFDuplicateItemException";
    /// Newly created IP set not propagated yet.
    pub const UNAVAILABLE: &str = "WAFUnavailableEntityException";
    /// IP set is still referenced by a web ACL.
    pub const ASSOCIATED: &str = "WAFAssociatedItemException";
}

/// Extracts the AWS WAF error code from a `CloudError` body (`awsErrorCodeOf`).
pub fn aws_waf_error_code(error: &CloudError) -> String {
    let Ok(parsed) = serde_json::from_str::<Value>(&error.body) else {
        return String::new();
    };
    let raw = parsed
        .get("__type")
        .or_else(|| parsed.get("code"))
        .or_else(|| parsed.get("Code"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let after_hash = raw.rsplit('#').next().unwrap_or(raw);
    after_hash
        .split(':')
        .next()
        .unwrap_or(after_hash)
        .trim()
        .to_string()
}

fn is_aws_waf_error(error: &CloudError, code: &str) -> bool {
    aws_waf_error_code(error) == code
}

fn explain_refusal(error: CloudError, subject: &str, iam_action: &str, what: &str) -> CloudError {
    if error.kind != FailureKind::Permission {
        return error;
    }
    let fix = match iam_action {
        "wafv2:UpdateWebACL" => {
            "Pick \"On, and OneUptime adds its rule\" under Block addresses in AWS WAF for the connection and run its setup command again, or add the rule to the web ACL in code."
        }
        "wafv2:GetWebACL" => {
            "Run the connection's setup command again: its read-only policy grants it."
        }
        _ => "Turn on Block addresses in AWS WAF for the connection, and run its setup command again.",
    };
    CloudError {
        message: format!(
            "AWS refused {iam_action} on {what}: {} may not call it. {fix}",
            subject.to_lowercase()
        ),
        kind: FailureKind::Permission,
        status: error.status,
        body: error.body,
    }
}

/// One sampled request returned by AWS WAF `GetSampledRequests` (`AwsWafSampledRequest`).
#[derive(Debug, Clone)]
pub struct AwsWafSampledRequest {
    /// Connecting client IP from `Request.ClientIP`.
    pub client_ip: String,
    /// Lowercased request headers.
    pub headers: HashMap<String, Vec<String>>,
    /// Timestamp of the sampled request.
    pub timestamp: Option<DateTime<Utc>>,
    /// Action taken (`"BLOCK"`, `"CHALLENGE"`, etc.).
    pub action: String,
}

/// Summary of an AWS WAF IP set (`AwsWafIpSetSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsWafIpSetSummary {
    /// IP set name.
    pub name: String,
    /// IP set UUID.
    pub id: String,
    /// IP set ARN.
    pub arn: String,
}

/// Full AWS WAF IP set (`AwsWafIpSet`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsWafIpSet {
    /// IP set name.
    pub name: String,
    /// IP set UUID.
    pub id: String,
    /// IP set ARN.
    pub arn: String,
    /// Description.
    pub description: String,
    /// `"IPV4"` or `"IPV6"`.
    pub ip_address_version: String,
    /// CIDRs currently in the set.
    pub addresses: Vec<String>,
    /// Optimistic lock token.
    pub lock_token: String,
}

/// Full AWS WAF web ACL (`AwsWafWebAcl`).
#[derive(Debug, Clone)]
pub struct AwsWafWebAcl {
    /// Raw `WebACL` JSON object from `GetWebACL`.
    pub web_acl: Value,
    /// Optimistic lock token.
    pub lock_token: String,
}

/// One addition requested for an AWS WAF IP set (`AwsWafSetAddition`).
#[derive(Debug, Clone)]
pub struct AwsWafSetAddition {
    /// Block canonical value.
    pub value: String,
    /// AWS WAF CIDR (`x.x.x.x/32`, ...).
    pub cidr: String,
}

/// Outcome for one value written to an AWS WAF IP set (`AwsWafSetWriteResult`).
#[derive(Debug, Clone)]
pub struct AwsWafSetWriteResult {
    /// Block canonical value.
    pub value: String,
    /// Whether the write succeeded.
    pub is_done: bool,
    /// Error message when `!is_done`.
    pub error: Option<String>,
}

/// Read/write outcome for a web ACL's rules (`AwsWafRuleState`).
#[derive(Debug, Clone)]
pub struct AwsWafRuleState {
    /// Status recorded on `SecurityBlockCloudWaf`.
    pub status: CloudWafStatus,
    /// Status message (`""` when enforcing).
    pub message: String,
    /// Set keys (`"block-ipv4"`, ...) currently enforced by rules.
    pub enforced_set_keys: Vec<String>,
    /// Priorities of OneUptime's rules (existing or next free).
    pub block_priority: Option<i64>,
    /// Priority of OneUptime's challenge rule.
    pub challenge_priority: Option<i64>,
    /// ARNs of OneUptime's IP sets by key.
    pub set_arns: HashMap<String, String>,
    /// Sampled metric names by action (`"Block"`, `"Challenge"`).
    pub sampled_metric_names: HashMap<String, String>,
}

/// Builds the JSON payload stored in `SecurityBlockCloudWaf.ruleDetails` (`getCloudWafRuleDetails`).
pub fn rule_details_json(
    state: &AwsWafRuleState,
    rule_names: &AwsWafRuleNames,
    adds_rule: bool,
) -> Value {
    let set_arns: Map<String, Value> = state
        .set_arns
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    let sampled: Map<String, Value> = state
        .sampled_metric_names
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    json!({
        "addsRule": adds_rule,
        "ruleNames": {
            "block": rule_names.block,
            "challenge": rule_names.challenge,
        },
        "setArns": Value::Object(set_arns),
        "priorities": {
            "block": state.block_priority,
            "challenge": state.challenge_priority,
        },
        "sampledMetricNames": Value::Object(sampled),
    })
}

fn cidr_key(cidr: &str) -> String {
    from_aws_waf_address(cidr).unwrap_or_else(|| cidr.trim().to_lowercase())
}

fn read_summary(value: &Value) -> Option<AwsWafIpSetSummary> {
    let obj = value.as_object()?;
    let name = obj.get("Name")?.as_str()?.trim();
    let id = obj.get("Id")?.as_str()?.trim();
    let arn = obj.get("ARN")?.as_str()?.trim();
    if name.is_empty() || id.is_empty() || arn.is_empty() {
        return None;
    }
    Some(AwsWafIpSetSummary {
        name: name.to_string(),
        id: id.to_string(),
        arn: arn.to_string(),
    })
}

fn update_web_acl_body(
    web_acl: &Value,
    rules: &[Value],
    scope: AwsWafScope,
    lock_token: &str,
) -> Value {
    let mut body = Map::new();
    if let Some(obj) = web_acl.as_object() {
        for (member, val) in obj {
            if !READ_ONLY_WEB_ACL_MEMBERS.contains(&member.as_str()) {
                body.insert(member.clone(), val.clone());
            }
        }
    }
    body.insert("Scope".to_string(), json!(scope.as_str()));
    body.insert("Rules".to_string(), Value::Array(rules.to_vec()));
    body.insert("LockToken".to_string(), json!(lock_token));
    Value::Object(body)
}

/// Manages one project's four AWS WAF IP sets and web ACL rules in one account, scope, and Region
/// (`AwsWafBlocklistGroup`).
#[derive(Debug)]
pub struct AwsWafBlocklistGroup {
    clouds: Arc<Clouds>,
    settings: ConnectionSettings,
    account_id: String,
    region: String,
    scope: AwsWafScope,
    /// Project's four IP set specs.
    pub specs: Vec<AwsWafBlocklistSetSpec>,
    /// Project's two rule names.
    pub rule_names: AwsWafRuleNames,
    summaries: Option<HashMap<String, AwsWafIpSetSummary>>,
    reads: HashMap<String, AwsWafIpSet>,
    last_write_at: HashMap<String, Instant>,
}

impl AwsWafBlocklistGroup {
    /// Creates a new group for one `(account_id, scope, region)` tuple.
    pub fn new(
        clouds: Arc<Clouds>,
        settings: ConnectionSettings,
        project_id: &str,
        account_id: String,
        region: String,
        scope: AwsWafScope,
    ) -> Self {
        Self {
            clouds,
            settings,
            account_id,
            region,
            scope,
            specs: aws_waf_blocklist_sets(project_id),
            rule_names: AwsWafRuleNames::for_project(project_id),
            summaries: None,
            reads: HashMap::new(),
            last_write_at: HashMap::new(),
        }
    }

    /// Shared lock key for every web ACL in this account, scope, and region (`getLockKey`).
    pub fn lock_key(
        project_id: &str,
        account_id: &str,
        region: &str,
        scope: AwsWafScope,
    ) -> String {
        format!(
            "AwsWaf:{project_id}:{account_id}:{}:{region}",
            scope.as_str()
        )
    }

    /// Looks up a set spec by key (`"block-ipv4"`, ...).
    pub fn spec(&self, key: &str) -> Option<&AwsWafBlocklistSetSpec> {
        self.specs.iter().find(|s| s.key == key)
    }

    /// Canonical values held in an IP set (`valuesOf`).
    pub fn values_of(set: &AwsWafIpSet) -> Vec<String> {
        set.addresses
            .iter()
            .filter_map(|cidr| from_aws_waf_address(cidr))
            .collect()
    }

    /// Full-set error message (`fullReason`).
    pub fn full_reason(spec: &AwsWafBlocklistSetSpec) -> String {
        format!("the AWS WAF IP set {} is full (10,000)", spec.name)
    }

    async fn space_write(&mut self, operation: &str) {
        if !WRITE_OPERATIONS.contains(&operation) || self.clouds.is_local() {
            return;
        }
        if let Some(last) = self.last_write_at.get(operation) {
            let elapsed = last.elapsed();
            if elapsed < AWS_WAF_WRITE_SPACING {
                tokio::time::sleep(AWS_WAF_WRITE_SPACING - elapsed).await;
            }
        }
        self.last_write_at
            .insert(operation.to_string(), Instant::now());
    }

    async fn call_waf(
        &mut self,
        operation: &str,
        iam_action: &str,
        body: &Value,
        what: &str,
        safe_to_repeat: bool,
    ) -> Result<Value, CloudError> {
        self.space_write(operation).await;
        let target = format!("{WAF_TARGET_PREFIX}.{operation}");
        let step = format!("{operation} request in {}", self.region);
        match self
            .clouds
            .aws_json_1_1(
                &self.settings,
                &self.account_id,
                WAF_SERVICE,
                &self.region,
                &target,
                body,
                &step,
                PROVIDER_TITLE,
                safe_to_repeat,
            )
            .await
        {
            Ok((json, _subject)) => Ok(json),
            Err(err) => {
                let subject = if self.settings.config_text("authMethod") != "aws-access-key" {
                    "The role"
                } else {
                    "The access key"
                };
                Err(explain_refusal(err, subject, iam_action, what))
            }
        }
    }

    /// Lists all IP sets in the scope & region and caches summaries of OneUptime's sets (`listSets`).
    pub async fn list_sets(
        &mut self,
        force: bool,
    ) -> Result<HashMap<String, AwsWafIpSetSummary>, CloudError> {
        if !force {
            if let Some(cached) = &self.summaries {
                return Ok(cached.clone());
            }
        }

        let mut all = Vec::new();
        let mut marker = String::new();
        let mut is_complete = false;
        let what = format!("the IP sets of {}", self.region);

        for _page in 0..MAX_LIST_PAGES {
            let mut body = json!({
                "Scope": self.scope.as_str(),
                "Limit": LIST_PAGE_SIZE,
            });
            if !marker.is_empty() {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("NextMarker".to_string(), json!(marker));
                }
            }
            let answer = self
                .call_waf("ListIPSets", "wafv2:ListIPSets", &body, &what, true)
                .await?;
            if let Some(items) = answer.get("IPSets").and_then(Value::as_array) {
                for item in items {
                    if let Some(summary) = read_summary(item) {
                        all.push(summary);
                    }
                }
            }
            let next = answer
                .get("NextMarker")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if next.is_empty() || next == marker {
                is_complete = true;
                break;
            }
            marker = next;
        }

        let by_name: HashMap<String, AwsWafIpSetSummary> =
            all.into_iter().map(|s| (s.name.clone(), s)).collect();
        let mut found = HashMap::new();
        for spec in &self.specs {
            if let Some(summary) = by_name.get(&spec.name) {
                found.insert(spec.key.to_string(), summary.clone());
            }
        }
        if !is_complete && found.len() < self.specs.len() {
            return Err(CloudError::settings(format!(
                "AWS WAF listed more IP sets in {} than OneUptime reads, so it could not tell whether its own are there.",
                self.region
            )));
        }

        self.summaries = Some(found.clone());
        Ok(found)
    }

    /// Reads one IP set by key (`readSet`), returning `None` if it does not exist.
    pub async fn read_set(&mut self, key: &str) -> Result<Option<AwsWafIpSet>, CloudError> {
        if let Some(cached) = self.reads.get(key) {
            return Ok(Some(cached.clone()));
        }
        let summaries = self.list_sets(false).await?;
        let Some(summary) = summaries.get(key).cloned() else {
            return Ok(None);
        };
        let body = json!({
            "Name": summary.name,
            "Scope": self.scope.as_str(),
            "Id": summary.id,
        });
        let what = format!("IP set {}", summary.name);
        let answer = match self
            .call_waf("GetIPSet", "wafv2:GetIPSet", &body, &what, true)
            .await
        {
            Ok(val) => val,
            Err(err) if is_aws_waf_error(&err, error_codes::NONEXISTENT) => {
                if let Some(s) = &mut self.summaries {
                    s.remove(key);
                }
                return Ok(None);
            }
            Err(err) => return Err(err),
        };

        let ip_set = answer.get("IPSet").and_then(Value::as_object);
        let set = AwsWafIpSet {
            name: ip_set
                .and_then(|o| o.get("Name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&summary.name)
                .to_string(),
            id: ip_set
                .and_then(|o| o.get("Id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&summary.id)
                .to_string(),
            arn: ip_set
                .and_then(|o| o.get("ARN"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&summary.arn)
                .to_string(),
            description: ip_set
                .and_then(|o| o.get("Description"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            ip_address_version: ip_set
                .and_then(|o| o.get("IPAddressVersion"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            addresses: ip_set
                .and_then(|o| o.get("Addresses"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            lock_token: answer
                .get("LockToken")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        };
        self.reads.insert(key.to_string(), set.clone());
        Ok(Some(set))
    }

    /// Ensures all four IP sets exist (`ensureSets`), returning ARN map keyed by set key.
    pub async fn ensure_sets(&mut self) -> Result<HashMap<String, String>, CloudError> {
        let specs = self.specs.clone();
        let mut arns = HashMap::new();
        for spec in &specs {
            let summary = self.ensure_set(spec, &[]).await?;
            arns.insert(spec.key.to_string(), summary.arn);
        }
        Ok(arns)
    }

    async fn ensure_set(
        &mut self,
        spec: &AwsWafBlocklistSetSpec,
        addresses: &[String],
    ) -> Result<AwsWafIpSetSummary, CloudError> {
        let existing = self.list_sets(false).await?.get(spec.key).cloned();
        if let Some(found) = existing {
            return Ok(found);
        }

        let body = json!({
            "Name": spec.name,
            "Scope": self.scope.as_str(),
            "Description": AWS_WAF_BLOCKLIST_SET_DESCRIPTION,
            "IPAddressVersion": spec.ip_address_version,
            "Addresses": addresses,
        });
        let what = format!("IP set {}", spec.name);
        match self
            .call_waf("CreateIPSet", "wafv2:CreateIPSet", &body, &what, true)
            .await
        {
            Ok(answer) => {
                let summary = answer
                    .get("Summary")
                    .and_then(read_summary)
                    .ok_or_else(|| {
                        CloudError::settings(format!(
                            "AWS WAF created IP set {} without saying its ARN.",
                            spec.name
                        ))
                    })?;
                if let Some(s) = &mut self.summaries {
                    s.insert(spec.key.to_string(), summary.clone());
                }
                self.reads.remove(spec.key);
                Ok(summary)
            }
            Err(err) if is_aws_waf_error(&err, error_codes::DUPLICATE) => {
                if let Some(listed) = self.list_sets(true).await?.get(spec.key).cloned() {
                    return Ok(listed);
                }
                Err(err)
            }
            Err(err) if is_aws_waf_error(&err, error_codes::LIMITS_EXCEEDED) => {
                Err(CloudError::settings(format!(
                    "AWS WAF could not make IP set {}: the account has as many IP sets in {} as AWS allows (100 unless raised). Delete one you no longer use, or ask AWS for more.",
                    spec.name, self.region
                )))
            }
            Err(err) => Err(err),
        }
    }

    /// Reads, modifies, and writes one IP set with optimistic lock retries (`changeSet`).
    pub async fn change_set(
        &mut self,
        key: &str,
        add: &[AwsWafSetAddition],
        remove: &[String],
    ) -> Result<(Vec<AwsWafSetWriteResult>, Vec<AwsWafSetWriteResult>), CloudError> {
        let Some(spec) = self.spec(key).cloned() else {
            return Err(CloudError::settings(format!(
                "OneUptime keeps no IP set \"{key}\"."
            )));
        };

        let fail_all = |error: String| {
            let added = add
                .iter()
                .map(|a| AwsWafSetWriteResult {
                    value: a.value.clone(),
                    is_done: false,
                    error: Some(error.clone()),
                })
                .collect();
            let removed = remove
                .iter()
                .map(|v| AwsWafSetWriteResult {
                    value: v.clone(),
                    is_done: false,
                    error: Some(error.clone()),
                })
                .collect();
            (added, removed)
        };

        for _attempt in 1..=AWS_WAF_LOCK_ATTEMPTS {
            let set = match self.read_set(key).await {
                Ok(Some(set)) => set,
                Ok(None) => {
                    let room: Vec<String> = add
                        .iter()
                        .take(AWS_WAF_IP_SET_MAX_ADDRESSES)
                        .map(|a| a.cidr.clone())
                        .collect();
                    if !room.is_empty() {
                        if let Err(err) = self.ensure_set(&spec, &room).await {
                            return Ok(fail_all(err.message));
                        }
                    }
                    let added = add
                        .iter()
                        .enumerate()
                        .map(|(idx, a)| {
                            if idx < AWS_WAF_IP_SET_MAX_ADDRESSES {
                                AwsWafSetWriteResult {
                                    value: a.value.clone(),
                                    is_done: true,
                                    error: None,
                                }
                            } else {
                                AwsWafSetWriteResult {
                                    value: a.value.clone(),
                                    is_done: false,
                                    error: Some(Self::full_reason(&spec)),
                                }
                            }
                        })
                        .collect();
                    let removed = remove
                        .iter()
                        .map(|v| AwsWafSetWriteResult {
                            value: v.clone(),
                            is_done: true,
                            error: None,
                        })
                        .collect();
                    return Ok((added, removed));
                }
                Err(err) => return Ok(fail_all(err.message)),
            };

            let removing: HashSet<String> = remove.iter().map(|v| cidr_key(v)).collect();
            let mut next = Vec::new();
            let mut held = HashSet::new();
            for cidr in &set.addresses {
                let k = cidr_key(cidr);
                if removing.contains(&k) || !held.insert(k) {
                    continue;
                }
                next.push(cidr.clone());
            }

            let mut added = Vec::with_capacity(add.len());
            for addition in add {
                let k = cidr_key(&addition.cidr);
                if held.contains(&k) {
                    added.push(AwsWafSetWriteResult {
                        value: addition.value.clone(),
                        is_done: true,
                        error: None,
                    });
                    continue;
                }
                if next.len() >= AWS_WAF_IP_SET_MAX_ADDRESSES {
                    added.push(AwsWafSetWriteResult {
                        value: addition.value.clone(),
                        is_done: false,
                        error: Some(Self::full_reason(&spec)),
                    });
                    continue;
                }
                held.insert(k);
                next.push(addition.cidr.clone());
                added.push(AwsWafSetWriteResult {
                    value: addition.value.clone(),
                    is_done: true,
                    error: None,
                });
            }

            let removed: Vec<AwsWafSetWriteResult> = remove
                .iter()
                .map(|v| AwsWafSetWriteResult {
                    value: v.clone(),
                    is_done: true,
                    error: None,
                })
                .collect();

            if next == set.addresses {
                return Ok((added, removed));
            }

            let desc = if set.description.is_empty() {
                AWS_WAF_BLOCKLIST_SET_DESCRIPTION
            } else {
                &set.description
            };
            let body = json!({
                "Name": set.name,
                "Scope": self.scope.as_str(),
                "Id": set.id,
                "Description": desc,
                "Addresses": next,
                "LockToken": set.lock_token,
            });
            let what = format!("IP set {}", set.name);
            let res = self
                .call_waf("UpdateIPSet", "wafv2:UpdateIPSet", &body, &what, true)
                .await;
            self.reads.remove(key);

            match res {
                Ok(_) => return Ok((added, removed)),
                Err(err) if is_aws_waf_error(&err, error_codes::OPTIMISTIC_LOCK) => continue,
                Err(err) if is_aws_waf_error(&err, error_codes::NONEXISTENT) => {
                    if let Some(s) = &mut self.summaries {
                        s.remove(key);
                    }
                    continue;
                }
                Err(err) if is_aws_waf_error(&err, error_codes::LIMITS_EXCEEDED) => {
                    let prev_keys: HashSet<String> =
                        set.addresses.iter().map(|c| cidr_key(c)).collect();
                    let added = added
                        .into_iter()
                        .map(|r| {
                            if r.is_done && !prev_keys.contains(&cidr_key(&r.value)) {
                                AwsWafSetWriteResult {
                                    value: r.value,
                                    is_done: false,
                                    error: Some(Self::full_reason(&spec)),
                                }
                            } else {
                                r
                            }
                        })
                        .collect();
                    let removed = removed
                        .into_iter()
                        .map(|r| AwsWafSetWriteResult {
                            value: r.value,
                            is_done: false,
                            error: Some(format!(
                                "AWS WAF refused the write to IP set {} as over its limits.",
                                spec.name
                            )),
                        })
                        .collect();
                    return Ok((added, removed));
                }
                Err(err) => return Ok(fail_all(err.message)),
            }
        }

        Ok(fail_all(format!(
            "IP set {} kept changing while OneUptime wrote it ({AWS_WAF_LOCK_ATTEMPTS} tries). OneUptime tries again shortly.",
            spec.name
        )))
    }

    /// Reads one web ACL (`readWebAcl`).
    pub async fn read_web_acl(&mut self, web_acl: &AwsWafArn) -> Result<AwsWafWebAcl, CloudError> {
        let body = json!({
            "Name": web_acl.name,
            "Scope": self.scope.as_str(),
            "Id": web_acl.id,
        });
        let what = format!("web ACL {}", web_acl.name);
        let answer = self
            .call_waf("GetWebACL", "wafv2:GetWebACL", &body, &what, true)
            .await?;
        Ok(AwsWafWebAcl {
            web_acl: answer.get("WebACL").cloned().unwrap_or_else(|| json!({})),
            lock_token: answer
                .get("LockToken")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        })
    }

    async fn set_refs(&mut self) -> Result<Vec<AwsWafSetRef>, CloudError> {
        let summaries = self.list_sets(false).await?;
        Ok(self
            .specs
            .iter()
            .filter_map(|spec| {
                let s = summaries.get(spec.key)?;
                Some(AwsWafSetRef {
                    key: spec.key,
                    arn: s.arn.clone(),
                    action: spec.action,
                })
            })
            .collect())
    }

    fn priorities_for_rules(&self, rules: &[Value]) -> (Option<i64>, Option<i64>) {
        let find = |name: &str| {
            rules.iter().find_map(|r| {
                (r.get("Name").and_then(Value::as_str) == Some(name))
                    .then(|| r.get("Priority").and_then(Value::as_i64))
                    .flatten()
            })
        };
        let block = find(&self.rule_names.block);
        let challenge = find(&self.rule_names.challenge);
        let missing = usize::from(block.is_none()) + usize::from(challenge.is_none());
        if missing == 0 {
            return (block, challenge);
        }
        let customer: Vec<i64> = rules
            .iter()
            .filter(|r| {
                let n = r.get("Name").and_then(Value::as_str).unwrap_or("");
                n != self.rule_names.block && n != self.rule_names.challenge
            })
            .filter_map(|r| r.get("Priority").and_then(Value::as_i64))
            .collect();
        let kept: Vec<i64> = [block, challenge].into_iter().flatten().collect();
        let mut free = pick_aws_waf_priorities(&customer, &kept, missing)
            .unwrap_or_default()
            .into_iter();
        (
            block.or_else(|| free.next()),
            challenge.or_else(|| free.next()),
        )
    }

    /// Reads the current enforcement state of a web ACL without modifying it (`readRuleState`).
    pub async fn read_rule_state(
        &mut self,
        web_acl: &AwsWafArn,
        client_address: ClientAddress,
        adds_rule: bool,
        existing_read: Option<AwsWafWebAcl>,
    ) -> Result<AwsWafRuleState, CloudError> {
        let read = match existing_read {
            Some(r) => r,
            None => self.read_web_acl(web_acl).await?,
        };
        let refs = self.set_refs().await?;
        let rules = read
            .web_acl
            .get("Rules")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let enforcement = super::types::find_aws_waf_enforcement(&rules, &refs, client_address);
        let set_arns: HashMap<String, String> = refs
            .into_iter()
            .map(|r| (r.key.to_string(), r.arn))
            .collect();
        let (block_priority, challenge_priority) = self.priorities_for_rules(&rules);
        let missing: Vec<&AwsWafBlocklistSetSpec> = self
            .specs
            .iter()
            .filter(|spec| !enforcement.enforced_set_keys.iter().any(|k| k == spec.key))
            .collect();

        if missing.is_empty() {
            return Ok(AwsWafRuleState {
                status: CloudWafStatus::Enforcing,
                message: String::new(),
                enforced_set_keys: enforcement.enforced_set_keys,
                block_priority,
                challenge_priority,
                set_arns,
                sampled_metric_names: enforcement.sampled_metric_names,
            });
        }

        let names: Vec<&str> = missing.iter().map(|s| s.name.as_str()).collect();
        let names = names.join(", ");
        let (status, message) = if adds_rule {
            (
                CloudWafStatus::Checking,
                format!(
                    "OneUptime's rule in {} does not block {names} yet.",
                    web_acl.name
                ),
            )
        } else {
            (
                CloudWafStatus::WaitingForRule,
                format!(
                    "{} has no rule that blocks {names} yet. Add OneUptime's rule to it, as its Rule tab shows.",
                    web_acl.name
                ),
            )
        };
        Ok(AwsWafRuleState {
            status,
            message,
            enforced_set_keys: enforcement.enforced_set_keys,
            block_priority,
            challenge_priority,
            set_arns,
            sampled_metric_names: enforcement.sampled_metric_names,
        })
    }

    fn failed_state(set_arns: HashMap<String, String>, message: String) -> AwsWafRuleState {
        AwsWafRuleState {
            status: CloudWafStatus::Failed,
            message,
            enforced_set_keys: Vec::new(),
            block_priority: None,
            challenge_priority: None,
            set_arns,
            sampled_metric_names: HashMap::new(),
        }
    }

    /// Ensures the four IP sets and OneUptime's two web ACL rules are in place (`ensureRules`).
    pub async fn ensure_rules(
        &mut self,
        web_acl: &AwsWafArn,
        client_address: ClientAddress,
    ) -> Result<AwsWafRuleState, CloudError> {
        let set_arns = self.ensure_sets().await?;
        let mut unavailable = 0usize;
        let mut attempt = 1usize;

        while attempt <= AWS_WAF_LOCK_ATTEMPTS {
            let read = self.read_web_acl(web_acl).await?;
            let rules = read
                .web_acl
                .get("Rules")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            let wanted = vec![
                (
                    Action::Block,
                    self.rule_names.block.clone(),
                    set_arns.get("block-ipv4").cloned().unwrap_or_default(),
                    set_arns.get("block-ipv6").cloned().unwrap_or_default(),
                ),
                (
                    Action::Challenge,
                    self.rule_names.challenge.clone(),
                    set_arns.get("challenge-ipv4").cloned().unwrap_or_default(),
                    set_arns.get("challenge-ipv6").cloned().unwrap_or_default(),
                ),
            ];

            match plan_aws_waf_rules(&rules, &wanted, client_address) {
                AwsWafRulePlan::NoFreePriority {
                    first_priority,
                    needed,
                } => {
                    let mut state = self
                        .read_rule_state(web_acl, client_address, true, Some(read))
                        .await?;
                    state.status = CloudWafStatus::NoFreePriority;
                    state.message = format!(
                        "{} has no free priority below its first rule (priority {first_priority}) for OneUptime's {}, and OneUptime never renumbers your rules. Free {} below it, and OneUptime adds {} there.",
                        web_acl.name,
                        if needed == 1 { "rule" } else { "two rules" },
                        if needed == 1 { "a priority" } else { "two priorities" },
                        if needed == 1 { "its rule" } else { "them" },
                    );
                    return Ok(state);
                }
                AwsWafRulePlan::Placed {
                    is_changed: false, ..
                } => {
                    return self
                        .read_rule_state(web_acl, client_address, true, Some(read))
                        .await;
                }
                AwsWafRulePlan::Placed {
                    rules: next_rules,
                    is_changed: true,
                    ..
                } => {
                    let body = update_web_acl_body(
                        &read.web_acl,
                        &next_rules,
                        self.scope,
                        &read.lock_token,
                    );
                    let what = format!("web ACL {}", web_acl.name);
                    match self
                        .call_waf("UpdateWebACL", "wafv2:UpdateWebACL", &body, &what, true)
                        .await
                    {
                        Ok(_) => {
                            let mut updated = read.web_acl.clone();
                            if let Some(obj) = updated.as_object_mut() {
                                obj.insert("Rules".to_string(), Value::Array(next_rules));
                            }
                            return self
                                .read_rule_state(
                                    web_acl,
                                    client_address,
                                    true,
                                    Some(AwsWafWebAcl {
                                        web_acl: updated,
                                        lock_token: read.lock_token,
                                    }),
                                )
                                .await;
                        }
                        Err(err) if is_aws_waf_error(&err, error_codes::OPTIMISTIC_LOCK) => {
                            attempt += 1;
                            continue;
                        }
                        Err(err)
                            if is_aws_waf_error(&err, error_codes::UNAVAILABLE)
                                && unavailable < AWS_WAF_UNAVAILABLE_ATTEMPTS =>
                        {
                            unavailable += 1;
                            let wait = if self.clouds.is_local() {
                                Duration::from_millis(10)
                            } else {
                                AWS_WAF_UNAVAILABLE_WAIT
                            };
                            tokio::time::sleep(wait).await;
                            continue;
                        }
                        Err(err) => {
                            let message = if is_aws_waf_error(&err, error_codes::LIMITS_EXCEEDED) {
                                format!(
                                    "AWS WAF refused OneUptime's rules in {} as over its limits: the web ACL may use no more capacity, or reference no more IP sets (50). Make room in it, and OneUptime adds its rules.",
                                    web_acl.name
                                )
                            } else {
                                format!(
                                    "OneUptime could not add its rules to {}: {}",
                                    web_acl.name, err.message
                                )
                            };
                            return Ok(Self::failed_state(set_arns, message));
                        }
                    }
                }
            }
        }

        Ok(Self::failed_state(
            set_arns,
            format!(
                "{} kept changing while OneUptime added its rules ({AWS_WAF_LOCK_ATTEMPTS} tries). OneUptime tries again shortly.",
                web_acl.name
            ),
        ))
    }

    /// Removes OneUptime's rules from a web ACL (`removeRules`).
    pub async fn remove_rules(&mut self, web_acl: &AwsWafArn) -> Result<bool, CloudError> {
        for _attempt in 1..=AWS_WAF_LOCK_ATTEMPTS {
            let read = self.read_web_acl(web_acl).await?;
            let rules = read
                .web_acl
                .get("Rules")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let kept = without_aws_waf_rules(&rules, &self.rule_names);
            if kept.len() == rules.len() {
                return Ok(false);
            }
            let body = update_web_acl_body(&read.web_acl, &kept, self.scope, &read.lock_token);
            let what = format!("web ACL {}", web_acl.name);
            match self
                .call_waf("UpdateWebACL", "wafv2:UpdateWebACL", &body, &what, true)
                .await
            {
                Ok(_) => return Ok(true),
                Err(err) if is_aws_waf_error(&err, error_codes::OPTIMISTIC_LOCK) => continue,
                Err(err) => return Err(err),
            }
        }
        Err(CloudError::settings(format!(
            "{} kept changing while OneUptime took its rules out ({AWS_WAF_LOCK_ATTEMPTS} tries). Try again.",
            web_acl.name
        )))
    }

    /// Empties and deletes the project's four IP sets (`emptyAndDeleteSets`).
    /// Returns names of sets left behind because they are still referenced by a rule.
    pub async fn empty_and_delete_sets(&mut self) -> Result<Vec<String>, CloudError> {
        let specs = self.specs.clone();
        let mut left = Vec::new();
        for spec in &specs {
            let existing = self.read_set(spec.key).await?;
            let remove_vals: Vec<String> = existing
                .as_ref()
                .map(|s| s.addresses.iter().map(|c| cidr_key(c)).collect())
                .unwrap_or_default();
            if !remove_vals.is_empty() {
                let (_added, removed) = self.change_set(spec.key, &[], &remove_vals).await?;
                if let Some(failed) = removed.into_iter().find(|r| !r.is_done) {
                    return Err(CloudError::settings(failed.error.unwrap_or_else(|| {
                        format!("OneUptime could not empty IP set {}.", spec.name)
                    })));
                }
            }

            let Some(set) = self.read_set(spec.key).await? else {
                continue;
            };
            let body = json!({
                "Name": set.name,
                "Scope": self.scope.as_str(),
                "Id": set.id,
                "LockToken": set.lock_token,
            });
            let what = format!("IP set {}", set.name);
            match self
                .call_waf("DeleteIPSet", "wafv2:DeleteIPSet", &body, &what, true)
                .await
            {
                Ok(_) => {
                    if let Some(s) = &mut self.summaries {
                        s.remove(spec.key);
                    }
                    self.reads.remove(spec.key);
                }
                Err(err) if is_aws_waf_error(&err, error_codes::NONEXISTENT) => continue,
                Err(err)
                    if is_aws_waf_error(&err, error_codes::ASSOCIATED)
                        || is_aws_waf_error(&err, error_codes::OPTIMISTIC_LOCK) =>
                {
                    left.push(spec.name.clone());
                }
                Err(err) => return Err(err),
            }
        }
        Ok(left)
    }

    /// Reads sampled requests for one rule metric (`getAwsWafSampledRequests`).
    pub async fn get_sampled_requests(
        &mut self,
        web_acl: &AwsWafArn,
        rule_metric_name: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        max_items: i64,
    ) -> Result<Vec<AwsWafSampledRequest>, CloudError> {
        let body = json!({
            "WebAclArn": web_acl.arn,
            "RuleMetricName": rule_metric_name,
            "Scope": self.scope.as_str(),
            "TimeWindow": {
                "StartTime": from.timestamp(),
                "EndTime": to.timestamp(),
            },
            "MaxItems": max_items.clamp(1, 500),
        });
        let what = format!("web ACL {}", web_acl.name);
        let answer = self
            .call_waf(
                "GetSampledRequests",
                "wafv2:GetSampledRequests",
                &body,
                &what,
                true,
            )
            .await?;
        let mut samples = Vec::new();
        if let Some(arr) = answer.get("SampledRequests").and_then(Value::as_array) {
            for item in arr {
                let Some(sample) = item.as_object() else {
                    continue;
                };
                let request = sample.get("Request").and_then(Value::as_object);
                let mut headers: HashMap<String, Vec<String>> = HashMap::new();
                if let Some(hdrs) = request
                    .and_then(|r| r.get("Headers"))
                    .and_then(Value::as_array)
                {
                    for hdr in hdrs {
                        if let Some(hobj) = hdr.as_object() {
                            let name = hobj
                                .get("Name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_lowercase();
                            if !name.is_empty() {
                                let val = hobj
                                    .get("Value")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                headers.entry(name).or_default().push(val);
                            }
                        }
                    }
                }
                let timestamp = sample.get("Timestamp").and_then(|t| {
                    if let Some(secs) = t.as_f64().filter(|n| n.is_finite()) {
                        DateTime::from_timestamp_millis((secs * 1000.0) as i64)
                    } else if let Some(s) = t.as_str() {
                        DateTime::parse_from_rfc3339(s)
                            .ok()
                            .map(|d| d.with_timezone(&Utc))
                    } else {
                        None
                    }
                });
                let client_ip = request
                    .and_then(|r| r.get("ClientIP"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let action = sample
                    .get("Action")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_uppercase();
                samples.push(AwsWafSampledRequest {
                    client_ip,
                    headers,
                    timestamp,
                    action,
                });
            }
        }
        Ok(samples)
    }

    /// Reads the latest sampled Block and Challenge timestamps for `address` (`readSampledBlocks`).
    pub async fn read_sampled_blocks(
        &mut self,
        web_acl: &AwsWafArn,
        client_address: ClientAddress,
        metric_names: &HashMap<Action, String>,
        address: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<HashMap<Action, DateTime<Utc>>, CloudError> {
        let Some(target) = from_aws_waf_address(address) else {
            return Ok(HashMap::new());
        };
        let mut latest: HashMap<Action, DateTime<Utc>> = HashMap::new();
        for action in [Action::Block, Action::Challenge] {
            let Some(metric_name) = metric_names.get(&action).filter(|m| !m.is_empty()) else {
                continue;
            };
            let samples = self
                .get_sampled_requests(web_acl, metric_name, from, to, 500)
                .await?;
            let expected_action = action.as_str().to_uppercase();
            for sample in samples {
                let Some(ts) = sample.timestamp else {
                    continue;
                };
                if sample.action != expected_action {
                    continue;
                }
                let matched = get_aws_waf_sample_client_address(
                    &sample.client_ip,
                    &sample.headers,
                    client_address,
                )
                .as_deref()
                    == Some(target.as_str());
                if !matched {
                    continue;
                }
                if latest.get(&action).is_none_or(|&prev| ts > prev) {
                    latest.insert(action, ts);
                }
            }
        }
        Ok(latest)
    }
}
