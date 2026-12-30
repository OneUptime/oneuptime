//! Google Cloud Armor security policy API & blocklist keeper (`CloudArmorApi.ts` + `CloudArmorBlocklist.ts`).

use super::azure::PermissionCheck;
use super::types::{
    build_cloud_armor_group_rule, build_cloud_armor_rule, choose_cloud_armor_mode,
    cloud_armor_address_attribute, cloud_armor_pass_priority, cloud_armor_required_permissions,
    cloud_waf_reason, cloud_waf_reasons, free_priorities, is_cloud_armor_group_rule, plan_slots,
    read_cloud_armor_rule, read_cloud_armor_rule_index, read_cloud_armor_user_ip_headers,
    to_cloud_armor_range, value_key, ClientAddress, CloudArmorGroupNames, CloudArmorMode,
    CloudArmorPolicyRef, CloudArmorRecordedRule, CloudArmorRuleDetails, CloudArmorRuleDrift,
    CloudArmorRuleRead, CloudWafSlotRefusal, CloudWafStatus, CloudWafValueSlot,
    SecurityBlockReason, CLOUD_ARMOR_ADDRESSES_PER_RULE, CLOUD_ARMOR_ADDRESS_GROUP_DESCRIPTION,
    CLOUD_ARMOR_HIGHEST_PRIORITY, CLOUD_ARMOR_IPV4_GROUP_CAPACITY, CLOUD_ARMOR_IPV6_GROUP_CAPACITY,
    CLOUD_ARMOR_LOWEST_PRIORITY, CLOUD_ARMOR_MAX_ONEUPTIME_RULES,
};
use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block_rules::read_value;
use http::Method;
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings, URI_COMPONENT};
use ou_domain_core::cloud_savings::clouds::Clouds;
use percent_encoding::utf8_percent_encode;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROVIDER_TITLE: &str = "Google Cloud Armor";
const OPERATION_WAIT: Duration = Duration::from_secs(90);
const OPERATION_POLL: Duration = Duration::from_secs(2);
const IPV4_ITEMS_PER_CALL: usize = 500;
const IPV6_ITEMS_PER_CALL: usize = 500;

fn enc(segment: &str) -> String {
    utf8_percent_encode(segment, URI_COMPONENT).to_string()
}

fn encode_path(path: &str) -> String {
    path.split('/').map(enc).collect::<Vec<_>>().join("/")
}

/// Extracts Google's error message from a `CloudError` (`readGoogleError`).
pub fn read_google_error(error: &CloudError) -> String {
    if let Ok(parsed) = serde_json::from_str::<Value>(&error.body) {
        if let Some(msg) = parsed
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return msg.to_string();
        }
    }
    if error.message.is_empty() {
        "unknown error".to_string()
    } else {
        error.message.clone()
    }
}

/// Structured Cloud Armor error carrying a localized `SecurityBlockReason` (`CloudArmorError`).
#[derive(Debug, Clone)]
pub struct CloudArmorError {
    /// Localized reason.
    pub reason: SecurityBlockReason,
}

impl CloudArmorError {
    /// Wraps a reason.
    pub fn new(reason: SecurityBlockReason) -> Self {
        Self { reason }
    }
}

impl fmt::Display for CloudArmorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason.fill_english())
    }
}

#[derive(Debug)]
enum ApiError {
    Cloud(CloudError),
    Operation { message: String },
}

impl ApiError {
    fn status(&self) -> Option<u16> {
        match self {
            Self::Cloud(e) => e.status,
            Self::Operation { .. } => None,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Cloud(e) => read_google_error(e),
            Self::Operation { message } => message.clone(),
        }
    }

    fn is_operation(&self) -> bool {
        matches!(self, Self::Operation { .. })
    }
}

impl From<CloudError> for ApiError {
    fn from(value: CloudError) -> Self {
        Self::Cloud(value)
    }
}

/// Low-level Google Cloud Armor & Network Security API client (`CloudArmorApi`).
#[derive(Debug, Clone)]
pub struct CloudArmorApi {
    clouds: Arc<Clouds>,
    settings: ConnectionSettings,
}

impl CloudArmorApi {
    /// Creates an API client using `clouds` and `settings`.
    pub fn new(clouds: Arc<Clouds>, settings: ConnectionSettings) -> Self {
        Self { clouds, settings }
    }

    fn policy_url(&self, policy: &CloudArmorPolicyRef) -> String {
        format!(
            "{}/{}",
            self.clouds.endpoints().gcp_compute(),
            encode_path(&policy.id)
        )
    }

    fn group_url(&self, project: &str, location: &str, name: Option<&str>) -> String {
        let base = format!(
            "{}/projects/{}/locations/{}/addressGroups",
            self.clouds.endpoints().gcp_network_security(),
            enc(project),
            enc(location)
        );
        match name {
            Some(n) => format!("{base}/{}", enc(n)),
            None => base,
        }
    }

    async fn request(
        &self,
        method: Method,
        url: &str,
        body: Option<&Value>,
        step: &str,
    ) -> Result<Value, ApiError> {
        self.clouds
            .gcp_request_json(&self.settings, method, url, body, step, PROVIDER_TITLE)
            .await
            .map_err(ApiError::Cloud)
    }

    async fn get_policy(&self, policy: &CloudArmorPolicyRef) -> Result<Value, ApiError> {
        self.request(
            Method::GET,
            &self.policy_url(policy),
            None,
            "security policy request",
        )
        .await
    }

    async fn get_rule(
        &self,
        policy: &CloudArmorPolicyRef,
        priority: i64,
    ) -> Result<Option<Value>, ApiError> {
        let url = format!("{}/getRule?priority={priority}", self.policy_url(policy));
        match self
            .request(Method::GET, &url, None, "security policy rule request")
            .await
        {
            Ok(v) => Ok(Some(v)),
            Err(e) if matches!(e.status(), Some(404 | 400)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn add_rule(&self, policy: &CloudArmorPolicyRef, rule: &Value) -> Result<(), ApiError> {
        let url = format!("{}/addRule", self.policy_url(policy));
        let op = self
            .request(Method::POST, &url, Some(rule), "security policy rule add")
            .await?;
        self.wait_compute_op(policy, op).await
    }

    async fn patch_rule(
        &self,
        policy: &CloudArmorPolicyRef,
        priority: i64,
        rule: &Value,
    ) -> Result<(), ApiError> {
        let url = format!("{}/patchRule?priority={priority}", self.policy_url(policy));
        let op = self
            .request(
                Method::POST,
                &url,
                Some(rule),
                "security policy rule update",
            )
            .await?;
        self.wait_compute_op(policy, op).await
    }

    async fn remove_rule(
        &self,
        policy: &CloudArmorPolicyRef,
        priority: i64,
    ) -> Result<(), ApiError> {
        let url = format!("{}/removeRule?priority={priority}", self.policy_url(policy));
        let op = self
            .request(Method::POST, &url, None, "security policy rule removal")
            .await?;
        self.wait_compute_op(policy, op).await
    }

    async fn wait_compute_op(
        &self,
        policy: &CloudArmorPolicyRef,
        mut current: Value,
    ) -> Result<(), ApiError> {
        let deadline = Instant::now() + OPERATION_WAIT;
        loop {
            if let Some(first) = current
                .get("error")
                .and_then(|e| e.get("errors"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
            {
                let msg = first
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        first
                            .get("code")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("unknown error");
                return Err(ApiError::Operation {
                    message: msg.to_string(),
                });
            }
            let status = current
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let name = current
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if status == "DONE" || name.is_empty() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(ApiError::Operation {
                    message: format!(
                        "Google Cloud has not finished OneUptime's change to {} yet. OneUptime reads the policy again on its next check.",
                        policy.name
                    ),
                });
            }
            let place = match &policy.region {
                Some(r) => format!("regions/{}", enc(r)),
                None => "global".to_string(),
            };
            let url = format!(
                "{}/projects/{}/{place}/operations/{}/wait",
                self.clouds.endpoints().gcp_compute(),
                enc(&policy.project),
                enc(&name)
            );
            current = self
                .request(Method::POST, &url, None, "operation wait")
                .await?;
        }
    }

    async fn get_project_tier(&self, project: &str) -> Result<String, ApiError> {
        let url = format!(
            "{}/projects/{}?fields=name%2CcloudArmorTier",
            self.clouds.endpoints().gcp_compute(),
            enc(project)
        );
        let answer = self
            .request(Method::GET, &url, None, "project request")
            .await?;
        let tier = answer
            .get("cloudArmorTier")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("CA_STANDARD");
        Ok(tier.to_string())
    }

    async fn get_address_group(
        &self,
        project: &str,
        location: &str,
        name: &str,
    ) -> Result<Option<Value>, ApiError> {
        let url = self.group_url(project, location, Some(name));
        match self
            .request(Method::GET, &url, None, "address group request")
            .await
        {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.status() == Some(404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn create_address_group(
        &self,
        project: &str,
        location: &str,
        name: &str,
        group_type: &str,
        capacity: usize,
        description: &str,
    ) -> Result<(), ApiError> {
        let url = format!(
            "{}?addressGroupId={}",
            self.group_url(project, location, None),
            enc(name)
        );
        let body = json!({
            "type": group_type,
            "capacity": capacity,
            "description": description,
            "purpose": ["CLOUD_ARMOR"],
            "items": [],
        });
        let op = self
            .request(Method::POST, &url, Some(&body), "address group creation")
            .await?;
        self.wait_network_security_op(op).await
    }

    async fn change_address_group_items(
        &self,
        project: &str,
        location: &str,
        name: &str,
        items: &[String],
        is_adding: bool,
    ) -> Result<(), ApiError> {
        if items.is_empty() {
            return Ok(());
        }
        let verb = if is_adding { "addItems" } else { "removeItems" };
        let step = if is_adding {
            "address group items add"
        } else {
            "address group items removal"
        };
        let url = format!("{}:{verb}", self.group_url(project, location, Some(name)));
        let op = self
            .request(Method::POST, &url, Some(&json!({ "items": items })), step)
            .await?;
        self.wait_network_security_op(op).await
    }

    async fn delete_address_group(
        &self,
        project: &str,
        location: &str,
        name: &str,
    ) -> Result<(), ApiError> {
        let url = self.group_url(project, location, Some(name));
        let op = match self
            .request(Method::DELETE, &url, None, "address group deletion")
            .await
        {
            Ok(v) => v,
            Err(e) if e.status() == Some(404) => return Ok(()),
            Err(e) => return Err(e),
        };
        self.wait_network_security_op(op).await
    }

    async fn wait_network_security_op(&self, mut current: Value) -> Result<(), ApiError> {
        let deadline = Instant::now() + OPERATION_WAIT;
        loop {
            if let Some(err) = current.get("error").and_then(Value::as_object) {
                if !err.is_empty() {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("unknown error");
                    return Err(ApiError::Operation {
                        message: msg.to_string(),
                    });
                }
            }
            let done = current.get("done").and_then(Value::as_bool) == Some(true);
            let name = current
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if done || name.is_empty() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(ApiError::Operation {
                    message: "Google Cloud has not finished OneUptime's change to its address group yet. OneUptime reads it again on its next check.".to_string(),
                });
            }
            let poll = if self.clouds.is_local() {
                Duration::from_millis(10)
            } else {
                OPERATION_POLL
            };
            tokio::time::sleep(poll).await;
            let url = format!(
                "{}/{}",
                self.clouds.endpoints().gcp_network_security(),
                encode_path(&name)
            );
            current = self
                .request(Method::GET, &url, None, "operation request")
                .await?;
        }
    }

    async fn test_permissions(
        &self,
        project: &str,
        permissions: &[&str],
    ) -> Result<HashSet<String>, ApiError> {
        let url = format!(
            "{}/projects/{}:testIamPermissions",
            self.clouds.endpoints().gcp_resource_manager_v1(),
            enc(project)
        );
        let answer = self
            .request(
                Method::POST,
                &url,
                Some(&json!({ "permissions": permissions })),
                "permissions test",
            )
            .await?;
        Ok(answer
            .get("permissions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnRuleState {
    InForce,
    ToRewrite,
    TurnedOff,
    Changed,
}

#[derive(Debug, Clone)]
struct OwnRule {
    index: i64,
    priority: i64,
    state: OwnRuleState,
    values: Vec<String>,
}

#[derive(Debug, Clone)]
struct GroupRule {
    priority: i64,
    state: OwnRuleState,
}

#[derive(Debug, Clone)]
struct GroupRead {
    name: String,
    family: AddressFamily,
    values: Option<Vec<String>>,
    capacity: usize,
}

#[derive(Debug, Clone)]
struct PolicyRead {
    own: Vec<OwnRule>,
    group_rule: Option<GroupRule>,
    deleted: Vec<CloudArmorRecordedRule>,
    pass_priority: Option<i64>,
    free_priorities: Vec<i64>,
    user_ip_headers: Vec<String>,
    policy_type: String,
}

/// One entry held in Cloud Armor (`CloudArmorHeld`).
#[derive(Debug, Clone)]
pub struct CloudArmorHeld {
    /// Canonical address/CIDR.
    pub value: String,
    /// Rule or group name (`"priority 3"`, `"oneuptime-1a2b3c4d-block-ipv4"`).
    pub holder: String,
    /// Why it is not in force, if drifted.
    pub not_in_force: Option<SecurityBlockReason>,
}

/// Current policy state returned by `read_state`, `set_up`, or `put_back` (`CloudArmorState`).
#[derive(Debug, Clone)]
pub struct CloudArmorState {
    /// Status recorded on `SecurityBlockCloudWaf`.
    pub status: CloudWafStatus,
    /// Localized status reason when not enforcing.
    pub reason: Option<SecurityBlockReason>,
    /// Held items.
    pub held: Vec<CloudArmorHeld>,
    /// Updated `ruleDetails`.
    pub details: CloudArmorRuleDetails,
    /// Total address capacity.
    pub capacity: usize,
    /// Localized full/no-free-priority reason.
    pub full_reason: SecurityBlockReason,
}

/// Per-value write result (`CloudArmorWriteResult`).
#[derive(Debug, Clone)]
pub struct CloudArmorWriteResult {
    /// Requested value.
    pub value: String,
    /// Whether done.
    pub is_done: bool,
    /// Holding rule/group name.
    pub holder: Option<String>,
    /// Failure reason when `!is_done`.
    pub reason: Option<SecurityBlockReason>,
}

/// Keeper for OneUptime's rules / address groups in one Cloud Armor policy
/// (`CloudArmorPolicyBlocklist`).
#[derive(Debug)]
pub struct CloudArmorPolicyBlocklist {
    api: CloudArmorApi,
    policy: CloudArmorPolicyRef,
    display_name: String,
    project_suffix: String,
    client_address: ClientAddress,
    cached: Option<PolicyRead>,
    groups_cache: Option<Vec<GroupRead>>,
    record: Option<CloudArmorRuleDetails>,
    is_waiting_for_priority: bool,
}

impl CloudArmorPolicyBlocklist {
    /// Creates a keeper for `policy`.
    pub fn new(
        clouds: Arc<Clouds>,
        settings: ConnectionSettings,
        policy: CloudArmorPolicyRef,
        display_name: String,
        project_suffix: String,
        client_address: ClientAddress,
        details: Option<CloudArmorRuleDetails>,
    ) -> Self {
        let is_waiting_for_priority = details.as_ref().is_some_and(|d| d.is_waiting_for_priority);
        Self {
            api: CloudArmorApi::new(clouds, settings),
            policy,
            display_name,
            project_suffix,
            client_address,
            cached: None,
            groups_cache: None,
            record: details,
            is_waiting_for_priority,
        }
    }

    /// Current mode (`Rules` or `AddressGroups`).
    pub fn mode(&self) -> CloudArmorMode {
        self.record
            .as_ref()
            .map_or(CloudArmorMode::Rules, |r| r.mode)
    }

    /// Shared address group names for this project.
    pub fn group_names(&self) -> CloudArmorGroupNames {
        CloudArmorGroupNames::for_suffix(&self.project_suffix)
    }

    fn expected_attribute(&self) -> &'static str {
        cloud_armor_address_attribute(self.client_address)
    }

    fn policy_name(&self) -> &str {
        if self.display_name.is_empty() {
            &self.policy.name
        } else {
            &self.display_name
        }
    }

    fn explain_failure(&self, error: &ApiError, is_write: bool) -> SecurityBlockReason {
        let policy = self.policy_name();
        let text = error.text();
        let lower = text.to_lowercase();
        if is_write && (lower.contains("quota") || lower.contains("limit exceeded")) {
            return cloud_waf_reason(
                cloud_waf_reasons::QUOTA_USED_UP,
                [("policy", policy), ("error", text.as_str())],
                std::iter::empty::<(&str, f64)>(),
            );
        }
        let perms =
            cloud_armor_required_permissions(self.policy.region.as_deref(), Some(self.mode()));
        match error.status() {
            Some(403) => cloud_waf_reason(
                if is_write {
                    cloud_waf_reasons::MAY_NOT_WRITE
                } else {
                    cloud_waf_reasons::MAY_NOT_READ
                },
                [
                    ("policy", policy),
                    (
                        "permission",
                        if is_write {
                            perms.get(1).copied().unwrap_or("")
                        } else {
                            perms.first().copied().unwrap_or("")
                        },
                    ),
                ],
                std::iter::empty::<(&str, f64)>(),
            ),
            Some(404) => cloud_waf_reason(
                cloud_waf_reasons::POLICY_NOT_FOUND,
                [("policy", policy)],
                std::iter::empty::<(&str, f64)>(),
            ),
            _ if is_write || error.is_operation() => cloud_waf_reason(
                cloud_waf_reasons::REFUSED,
                [
                    ("policy", policy),
                    ("cloud", "Cloud Armor"),
                    ("error", text.as_str()),
                ],
                std::iter::empty::<(&str, f64)>(),
            ),
            _ => cloud_waf_reason(
                cloud_waf_reasons::COULD_NOT_READ,
                [("policy", policy), ("error", text.as_str())],
                std::iter::empty::<(&str, f64)>(),
            ),
        }
    }

    fn classify_rule(&self, read: &CloudArmorRuleRead) -> OwnRuleState {
        let Some(attr) = read.attribute.as_deref() else {
            return OwnRuleState::Changed;
        };
        if !read.is_deny {
            return OwnRuleState::Changed;
        }
        if attr != self.expected_attribute() {
            if self.record.as_ref().map(|r| r.attribute.as_str()) != Some(attr) {
                return OwnRuleState::Changed;
            }
            return if read.is_preview {
                OwnRuleState::TurnedOff
            } else {
                OwnRuleState::ToRewrite
            };
        }
        if read.is_preview {
            OwnRuleState::TurnedOff
        } else {
            OwnRuleState::InForce
        }
    }

    fn group_expression(&self, attribute: &str) -> String {
        let rule = build_cloud_armor_group_rule(0, &self.project_suffix, attribute);
        rule.get("match")
            .and_then(|m| m.get("expr"))
            .and_then(|e| e.get("expression"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }

    fn classify_group_rule(&self, read: &CloudArmorRuleRead) -> OwnRuleState {
        if !read.is_deny {
            return OwnRuleState::Changed;
        }
        let expected = self.group_expression(self.expected_attribute());
        if read.expression == expected {
            return if read.is_preview {
                OwnRuleState::TurnedOff
            } else {
                OwnRuleState::InForce
            };
        }
        if let Some(rec) = &self.record {
            let written = self.group_expression(&rec.attribute);
            if read.expression == written {
                return if read.is_preview {
                    OwnRuleState::TurnedOff
                } else {
                    OwnRuleState::ToRewrite
                };
            }
        }
        OwnRuleState::Changed
    }

    async fn read(&mut self, force: bool) -> Result<PolicyRead, CloudArmorError> {
        if !force {
            if let Some(cached) = &self.cached {
                return Ok(cached.clone());
            }
        }
        let policy = self
            .api
            .get_policy(&self.policy)
            .await
            .map_err(|e| CloudArmorError::new(self.explain_failure(&e, false)))?;
        let rules = policy
            .get("rules")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut own = Vec::new();
        let mut group_rule = None;
        for rule in &rules {
            let read = read_cloud_armor_rule(rule);
            let Some(priority) = read.priority else {
                continue;
            };
            if is_cloud_armor_group_rule(&read.description, &self.project_suffix) {
                if group_rule.is_none() {
                    group_rule = Some(GroupRule {
                        priority,
                        state: self.classify_group_rule(&read),
                    });
                }
                continue;
            }
            let Some(index) = read_cloud_armor_rule_index(&read.description, &self.project_suffix)
            else {
                continue;
            };
            let mut seen = HashSet::new();
            let values: Vec<String> = read
                .values
                .iter()
                .filter(|v| seen.insert(value_key(v)))
                .cloned()
                .collect();
            own.push(OwnRule {
                index,
                priority,
                state: self.classify_rule(&read),
                values,
            });
        }
        own.sort_by_key(|r| r.index);

        let live_indices: HashSet<i64> = own.iter().map(|r| r.index).collect();
        let deleted: Vec<CloudArmorRecordedRule> = self
            .record
            .as_ref()
            .map(|r| {
                r.rules
                    .iter()
                    .filter(|rule| !live_indices.contains(&rule.index))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let pass_priority = cloud_armor_pass_priority(&rules);
        let used: Vec<i64> = rules
            .iter()
            .filter_map(|r| r.get("priority").and_then(Value::as_i64))
            .collect();
        let free = free_priorities(
            &used,
            pass_priority,
            CLOUD_ARMOR_LOWEST_PRIORITY,
            CLOUD_ARMOR_HIGHEST_PRIORITY,
            CLOUD_ARMOR_MAX_ONEUPTIME_RULES,
        );
        let policy_type = policy
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("CLOUD_ARMOR")
            .to_string();
        let parsed = PolicyRead {
            own,
            group_rule,
            deleted,
            pass_priority,
            free_priorities: free,
            user_ip_headers: read_cloud_armor_user_ip_headers(&policy),
            policy_type,
        };
        self.cached = Some(parsed.clone());
        Ok(parsed)
    }

    async fn read_groups(&mut self, force: bool) -> Result<Vec<GroupRead>, CloudArmorError> {
        if !force {
            if let Some(cached) = &self.groups_cache {
                return Ok(cached.clone());
            }
        }
        let names = self.group_names();
        let mut out = Vec::with_capacity(2);
        for (name, family, default_cap) in [
            (
                names.ipv4,
                AddressFamily::V4,
                CLOUD_ARMOR_IPV4_GROUP_CAPACITY,
            ),
            (
                names.ipv6,
                AddressFamily::V6,
                CLOUD_ARMOR_IPV6_GROUP_CAPACITY,
            ),
        ] {
            let group = self
                .api
                .get_address_group(&self.policy.project, "global", &name)
                .await
                .map_err(|e| CloudArmorError::new(self.explain_failure(&e, false)))?;
            let (values, capacity) = match group {
                None => (None, default_cap),
                Some(g) => {
                    let vals = g
                        .get("items")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .filter_map(read_value)
                                .map(|r| r.value)
                                .collect()
                        })
                        .unwrap_or_default();
                    let cap = g
                        .get("capacity")
                        .and_then(Value::as_u64)
                        .filter(|&c| c > 0)
                        .map_or(default_cap, |c| c as usize);
                    (Some(vals), cap)
                }
            };
            out.push(GroupRead {
                name,
                family,
                values,
                capacity,
            });
        }
        self.groups_cache = Some(out.clone());
        Ok(out)
    }

    /// Current `CloudArmorRuleDetails` merged with latest policy facts (`getDetails`).
    pub fn details(&self) -> CloudArmorRuleDetails {
        let base = self
            .record
            .clone()
            .unwrap_or_else(|| CloudArmorRuleDetails {
                mode: CloudArmorMode::Rules,
                policy_type: self
                    .cached
                    .as_ref()
                    .map_or_else(|| "CLOUD_ARMOR".to_string(), |r| r.policy_type.clone()),
                attribute: self.expected_attribute().to_string(),
                rules: Vec::new(),
                group_rule_priority: None,
                groups: None,
                next_index: 1,
                drift: Vec::new(),
                free_priorities: Vec::new(),
                is_waiting_for_priority: false,
                user_ip_headers: Vec::new(),
                tier: String::new(),
            });
        let Some(read) = &self.cached else {
            return CloudArmorRuleDetails {
                is_waiting_for_priority: self.is_waiting_for_priority,
                ..base
            };
        };
        let mut drift: Vec<(i64, i64, CloudArmorRuleDrift)> = read
            .own
            .iter()
            .filter_map(|r| match r.state {
                OwnRuleState::TurnedOff => {
                    Some((r.priority, r.index, CloudArmorRuleDrift::TurnedOff))
                }
                OwnRuleState::Changed => Some((r.priority, r.index, CloudArmorRuleDrift::Changed)),
                _ => None,
            })
            .collect();
        for del in &read.deleted {
            drift.push((del.priority, del.index, CloudArmorRuleDrift::Deleted));
        }
        if base.mode == CloudArmorMode::AddressGroups {
            if let Some(gr) = &read.group_rule {
                match gr.state {
                    OwnRuleState::TurnedOff => {
                        drift.push((gr.priority, 0, CloudArmorRuleDrift::TurnedOff));
                    }
                    OwnRuleState::Changed => {
                        drift.push((gr.priority, 0, CloudArmorRuleDrift::Changed));
                    }
                    _ => {}
                }
            } else if let Some(prio) = base.group_rule_priority {
                drift.push((prio, 0, CloudArmorRuleDrift::Deleted));
            }
        }
        let next_index = read
            .own
            .iter()
            .map(|r| r.index + 1)
            .fold(base.next_index.max(1), i64::max);
        CloudArmorRuleDetails {
            policy_type: read.policy_type.clone(),
            drift,
            free_priorities: read.free_priorities.clone(),
            is_waiting_for_priority: self.is_waiting_for_priority,
            user_ip_headers: read.user_ip_headers.clone(),
            next_index,
            ..base
        }
    }

    fn rule_reason(&self, drift: CloudArmorRuleDrift, priority: i64) -> SecurityBlockReason {
        let tpl = match drift {
            CloudArmorRuleDrift::TurnedOff => cloud_waf_reasons::PRIORITY_RULE_TURNED_OFF,
            CloudArmorRuleDrift::Changed => cloud_waf_reasons::PRIORITY_RULE_CHANGED,
            CloudArmorRuleDrift::Deleted => cloud_waf_reasons::PRIORITY_RULE_DELETED,
        };
        cloud_waf_reason(
            tpl,
            [
                ("policy", self.policy_name().to_string()),
                ("priority", priority.to_string()),
            ],
            std::iter::empty::<(&str, f64)>(),
        )
    }

    fn no_room_reason(
        &self,
        read: &PolicyRead,
        refusal: CloudWafSlotRefusal,
    ) -> SecurityBlockReason {
        let policy = self.policy_name();
        if refusal == CloudWafSlotRefusal::Full {
            return cloud_waf_reason(
                cloud_waf_reasons::RULES_FULL,
                [("policy", policy)],
                [(
                    "addresses",
                    (CLOUD_ARMOR_MAX_ONEUPTIME_RULES * CLOUD_ARMOR_ADDRESSES_PER_RULE) as f64,
                )],
            );
        }
        match read.pass_priority {
            None => cloud_waf_reason(
                cloud_waf_reasons::NO_FREE_PRIORITY_AT_ALL,
                [
                    ("policy", policy.to_string()),
                    ("lowest", CLOUD_ARMOR_LOWEST_PRIORITY.to_string()),
                    ("highest", CLOUD_ARMOR_HIGHEST_PRIORITY.to_string()),
                ],
                std::iter::empty::<(&str, f64)>(),
            ),
            Some(priority) => cloud_waf_reason(
                cloud_waf_reasons::NO_FREE_PRIORITY,
                [
                    ("policy", policy.to_string()),
                    ("priority", priority.to_string()),
                ],
                std::iter::empty::<(&str, f64)>(),
            ),
        }
    }

    /// Reads policy status, held items, capacity, and drift (`readState`).
    pub async fn read_state(&mut self, force: bool) -> Result<CloudArmorState, CloudArmorError> {
        let read = self.read(force).await?;
        let mut held = Vec::new();
        let mut drift: Option<SecurityBlockReason> = None;

        let (capacity, is_stuck) = if self.mode() == CloudArmorMode::AddressGroups {
            let groups = self.read_groups(force).await?;
            let rule_reason = match &read.group_rule {
                Some(gr) => match gr.state {
                    OwnRuleState::TurnedOff => {
                        Some(self.rule_reason(CloudArmorRuleDrift::TurnedOff, gr.priority))
                    }
                    OwnRuleState::Changed => {
                        Some(self.rule_reason(CloudArmorRuleDrift::Changed, gr.priority))
                    }
                    _ => None,
                },
                None => self
                    .record
                    .as_ref()
                    .and_then(|r| r.group_rule_priority)
                    .map(|p| self.rule_reason(CloudArmorRuleDrift::Deleted, p)),
            };
            drift = rule_reason.clone();
            let mut cap = 0usize;
            for group in &groups {
                let Some(values) = &group.values else {
                    if self.record.as_ref().is_some_and(|r| r.groups.is_some()) && drift.is_none() {
                        drift = Some(cloud_waf_reason(
                            cloud_waf_reasons::GROUP_DELETED,
                            [("group", group.name.as_str())],
                            std::iter::empty::<(&str, f64)>(),
                        ));
                    }
                    continue;
                };
                cap += group.capacity;
                for v in values {
                    held.push(CloudArmorHeld {
                        value: v.clone(),
                        holder: group.name.clone(),
                        not_in_force: rule_reason.clone(),
                    });
                }
            }
            (
                cap,
                read.group_rule.is_none() && read.free_priorities.is_empty(),
            )
        } else {
            for rule in &read.own {
                let rule_drift = match rule.state {
                    OwnRuleState::TurnedOff => Some(CloudArmorRuleDrift::TurnedOff),
                    OwnRuleState::Changed => Some(CloudArmorRuleDrift::Changed),
                    _ => None,
                };
                let rule_reason = rule_drift.map(|d| self.rule_reason(d, rule.priority));
                if drift.is_none() {
                    drift = rule_reason.clone();
                }
                for v in &rule.values {
                    held.push(CloudArmorHeld {
                        value: v.clone(),
                        holder: format!("priority {}", rule.priority),
                        not_in_force: rule_reason.clone(),
                    });
                }
            }
            for rule in &read.deleted {
                let rule_reason = self.rule_reason(CloudArmorRuleDrift::Deleted, rule.priority);
                if drift.is_none() {
                    drift = Some(rule_reason.clone());
                }
                for v in &rule.values {
                    held.push(CloudArmorHeld {
                        value: v.clone(),
                        holder: format!("priority {}", rule.priority),
                        not_in_force: Some(rule_reason.clone()),
                    });
                }
            }
            let own_rules = read.own.len() + read.deleted.len();
            let addable = read
                .free_priorities
                .len()
                .min(CLOUD_ARMOR_MAX_ONEUPTIME_RULES.saturating_sub(own_rules));
            (
                CLOUD_ARMOR_ADDRESSES_PER_RULE * (own_rules + addable),
                own_rules == 0 && read.free_priorities.is_empty(),
            )
        };

        let (status, reason) = if let Some(r) = drift {
            (CloudWafStatus::Drifted, Some(r))
        } else if is_stuck || (self.is_waiting_for_priority && read.free_priorities.is_empty()) {
            (
                CloudWafStatus::NoFreePriority,
                Some(self.no_room_reason(&read, CloudWafSlotRefusal::NoFreePriority)),
            )
        } else {
            (CloudWafStatus::Enforcing, None)
        };

        let full_reason = self.no_room_reason(
            &read,
            if read.free_priorities.is_empty() {
                CloudWafSlotRefusal::NoFreePriority
            } else {
                CloudWafSlotRefusal::Full
            },
        );

        Ok(CloudArmorState {
            status,
            reason,
            held,
            details: self.details(),
            capacity,
            full_reason,
        })
    }

    /// Selects mode on first setup and ensures address groups / rewrites (`setUp`).
    pub async fn set_up(&mut self) -> Result<CloudArmorState, CloudArmorError> {
        let read = self.read(false).await?;
        if self.record.is_none() {
            let tier = self
                .api
                .get_project_tier(&self.policy.project)
                .await
                .map_err(|e| CloudArmorError::new(self.explain_failure(&e, false)))?;
            let mode =
                choose_cloud_armor_mode(&tier, &read.policy_type, self.policy.region.as_deref());
            self.record = Some(CloudArmorRuleDetails {
                mode,
                policy_type: read.policy_type.clone(),
                attribute: self.expected_attribute().to_string(),
                rules: Vec::new(),
                group_rule_priority: None,
                groups: None,
                next_index: 1,
                drift: Vec::new(),
                free_priorities: read.free_priorities.clone(),
                is_waiting_for_priority: false,
                user_ip_headers: read.user_ip_headers.clone(),
                tier,
            });
        }
        if self.mode() == CloudArmorMode::AddressGroups {
            self.ensure_groups_and_rule(false).await?;
        } else {
            self.rewrite_if_needed().await?;
        }
        self.read_state(true).await
    }

    async fn ensure_groups_and_rule(
        &mut self,
        is_putting_back: bool,
    ) -> Result<(), CloudArmorError> {
        let groups = self.read_groups(false).await?;
        let names = self.group_names();

        if self.record.as_ref().is_none_or(|r| r.groups.is_none()) || is_putting_back {
            for group in &groups {
                if group.values.is_some() {
                    continue;
                }
                let (gtype, cap) = match group.family {
                    AddressFamily::V4 => ("IPV4", CLOUD_ARMOR_IPV4_GROUP_CAPACITY),
                    AddressFamily::V6 => ("IPV6", CLOUD_ARMOR_IPV6_GROUP_CAPACITY),
                };
                self.api
                    .create_address_group(
                        &self.policy.project,
                        "global",
                        &group.name,
                        gtype,
                        cap,
                        CLOUD_ARMOR_ADDRESS_GROUP_DESCRIPTION,
                    )
                    .await
                    .map_err(|e| CloudArmorError::new(self.explain_failure(&e, true)))?;
            }
            self.groups_cache = None;
            let mut d = self.details();
            d.groups = Some(names);
            self.record = Some(d);
        }

        let read = self.read(false).await?;
        let recorded_prio = self.record.as_ref().and_then(|r| r.group_rule_priority);
        let is_deleted = read.group_rule.is_none() && recorded_prio.is_some();

        if let Some(gr) = &read.group_rule {
            if gr.state == OwnRuleState::ToRewrite {
                self.write_group_rule(gr.priority, true).await?;
            }
            return Ok(());
        }
        if is_deleted && !is_putting_back {
            return Ok(());
        }
        let priority = recorded_prio
            .filter(|p| read.free_priorities.contains(p))
            .or_else(|| read.free_priorities.first().copied());
        let Some(priority) = priority else {
            self.is_waiting_for_priority = true;
            return Ok(());
        };
        self.write_group_rule(priority, false).await
    }

    async fn write_group_rule(
        &mut self,
        priority: i64,
        is_patch: bool,
    ) -> Result<(), CloudArmorError> {
        let rule =
            build_cloud_armor_group_rule(priority, &self.project_suffix, self.expected_attribute());
        let res = if is_patch {
            self.api.patch_rule(&self.policy, priority, &rule).await
        } else {
            self.api.add_rule(&self.policy, &rule).await
        };
        res.map_err(|e| CloudArmorError::new(self.explain_failure(&e, true)))?;
        self.cached = None;
        self.is_waiting_for_priority = false;
        let mut d = self.details();
        d.group_rule_priority = Some(priority);
        d.attribute = self.expected_attribute().to_string();
        self.record = Some(d);
        Ok(())
    }

    /// Applies additions and removals (`change`).
    pub async fn change(
        &mut self,
        add: &[String],
        remove: &[String],
    ) -> (Vec<CloudArmorWriteResult>, Vec<CloudArmorWriteResult>) {
        let mut addable = Vec::new();
        let mut refused = Vec::new();
        for value in add {
            if to_cloud_armor_range(value).is_some() {
                addable.push(value.clone());
            } else {
                refused.push(CloudArmorWriteResult {
                    value: value.clone(),
                    is_done: false,
                    holder: None,
                    reason: Some(cloud_waf_reason(
                        cloud_waf_reasons::NOT_AN_ADDRESS,
                        [("product", "Cloud Armor")],
                        std::iter::empty::<(&str, f64)>(),
                    )),
                });
            }
        }
        let res = if self.mode() == CloudArmorMode::AddressGroups {
            self.change_groups(&addable, remove).await
        } else {
            self.change_rules(&addable, remove).await
        };
        match res {
            Ok((mut added, removed)) => {
                added.extend(refused);
                (added, removed)
            }
            Err(err) => {
                let mut added: Vec<CloudArmorWriteResult> = addable
                    .iter()
                    .map(|v| CloudArmorWriteResult {
                        value: v.clone(),
                        is_done: false,
                        holder: None,
                        reason: Some(err.reason.clone()),
                    })
                    .collect();
                added.extend(refused);
                let removed = remove
                    .iter()
                    .map(|v| CloudArmorWriteResult {
                        value: v.clone(),
                        is_done: false,
                        holder: None,
                        reason: Some(err.reason.clone()),
                    })
                    .collect();
                (added, removed)
            }
        }
    }

    async fn change_groups(
        &mut self,
        add: &[String],
        remove: &[String],
    ) -> Result<(Vec<CloudArmorWriteResult>, Vec<CloudArmorWriteResult>), CloudArmorError> {
        if self.record.as_ref().is_none_or(|r| r.groups.is_none()) {
            self.ensure_groups_and_rule(false).await?;
        }
        let groups = self.read_groups(false).await?;
        let mut added = Vec::new();
        let mut removed = Vec::new();

        for group in &groups {
            let of_family = |v: &&String| {
                read_value(v)
                    .and_then(|r| r.block)
                    .is_some_and(|b| b.family == group.family)
            };
            let adding: Vec<String> = add.iter().filter(of_family).cloned().collect();
            let removing: Vec<String> = remove.iter().filter(of_family).cloned().collect();

            let Some(existing_vals) = &group.values else {
                let reason = cloud_waf_reason(
                    cloud_waf_reasons::GROUP_DELETED,
                    [("group", group.name.as_str())],
                    std::iter::empty::<(&str, f64)>(),
                );
                for v in adding {
                    added.push(CloudArmorWriteResult {
                        value: v,
                        is_done: false,
                        holder: None,
                        reason: Some(reason.clone()),
                    });
                }
                for v in removing {
                    removed.push(CloudArmorWriteResult {
                        value: v,
                        is_done: true,
                        holder: None,
                        reason: None,
                    });
                }
                continue;
            };

            let mut held: HashSet<String> = existing_vals.iter().map(|v| value_key(v)).collect();
            let to_remove: Vec<String> = removing
                .iter()
                .filter(|v| held.contains(&value_key(v)))
                .cloned()
                .collect();
            for v in &to_remove {
                held.remove(&value_key(v));
            }
            let room = group.capacity.saturating_sub(held.len());
            let mut to_add = Vec::new();
            for v in &adding {
                let k = value_key(v);
                if held.contains(&k) {
                    added.push(CloudArmorWriteResult {
                        value: v.clone(),
                        is_done: true,
                        holder: Some(group.name.clone()),
                        reason: None,
                    });
                    continue;
                }
                if to_add.len() >= room {
                    added.push(CloudArmorWriteResult {
                        value: v.clone(),
                        is_done: false,
                        holder: None,
                        reason: Some(cloud_waf_reason(
                            cloud_waf_reasons::GROUP_FULL,
                            [("group", group.name.as_str())],
                            [("capacity", group.capacity as f64)],
                        )),
                    });
                    continue;
                }
                held.insert(k);
                to_add.push(v.clone());
            }

            let per_call = match group.family {
                AddressFamily::V4 => IPV4_ITEMS_PER_CALL,
                AddressFamily::V6 => IPV6_ITEMS_PER_CALL,
            };
            for chunk in to_remove.chunks(per_call) {
                let ranges: Vec<String> = chunk
                    .iter()
                    .filter_map(|v| to_cloud_armor_range(v))
                    .collect();
                self.api
                    .change_address_group_items(
                        &self.policy.project,
                        "global",
                        &group.name,
                        &ranges,
                        false,
                    )
                    .await
                    .map_err(|e| CloudArmorError::new(self.explain_failure(&e, true)))?;
            }
            for v in removing {
                removed.push(CloudArmorWriteResult {
                    value: v,
                    is_done: true,
                    holder: None,
                    reason: None,
                });
            }
            for chunk in to_add.chunks(per_call) {
                let ranges: Vec<String> = chunk
                    .iter()
                    .filter_map(|v| to_cloud_armor_range(v))
                    .collect();
                self.api
                    .change_address_group_items(
                        &self.policy.project,
                        "global",
                        &group.name,
                        &ranges,
                        true,
                    )
                    .await
                    .map_err(|e| CloudArmorError::new(self.explain_failure(&e, true)))?;
            }
            for v in to_add {
                added.push(CloudArmorWriteResult {
                    value: v,
                    is_done: true,
                    holder: Some(group.name.clone()),
                    reason: None,
                });
            }
        }

        self.groups_cache = None;
        if added.iter().any(|r| r.is_done) {
            self.ensure_groups_and_rule(false).await?;
        }
        Ok((added, removed))
    }

    async fn is_still_own(&self, priority: i64, index: i64) -> Result<bool, ApiError> {
        let Some(rule) = self.api.get_rule(&self.policy, priority).await? else {
            return Ok(false);
        };
        let desc = rule
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        Ok(read_cloud_armor_rule_index(desc, &self.project_suffix) == Some(index))
    }

    async fn change_rules(
        &mut self,
        add: &[String],
        remove: &[String],
    ) -> Result<(Vec<CloudArmorWriteResult>, Vec<CloudArmorWriteResult>), CloudArmorError> {
        let read = self.read(false).await?;
        let removing: HashSet<String> = remove.iter().map(|v| value_key(v)).collect();
        let slots: Vec<CloudWafValueSlot> = read
            .own
            .iter()
            .filter(|r| r.state != OwnRuleState::Changed)
            .map(|r| CloudWafValueSlot {
                index: r.index,
                priority: r.priority,
                values: r.values.clone(),
                is_frozen: r.state == OwnRuleState::TurnedOff,
            })
            .collect();
        let changed_count = read
            .own
            .iter()
            .filter(|r| r.state == OwnRuleState::Changed)
            .count();
        let max_slots =
            CLOUD_ARMOR_MAX_ONEUPTIME_RULES.saturating_sub(read.deleted.len() + changed_count);
        let min_next = read
            .deleted
            .iter()
            .map(|r| r.index + 1)
            .fold(self.record.as_ref().map_or(1, |r| r.next_index), i64::max);
        let plan = plan_slots(
            &slots,
            add,
            remove,
            CLOUD_ARMOR_ADDRESSES_PER_RULE,
            max_slots,
            &read.free_priorities,
            Some(min_next),
        );
        let by_index: HashMap<i64, &OwnRule> = read.own.iter().map(|r| (r.index, r)).collect();
        let mut failed: HashMap<i64, SecurityBlockReason> = HashMap::new();
        let mut written_slots: Vec<CloudWafValueSlot> = Vec::new();

        let build = |slot: &CloudWafValueSlot| -> Value {
            let mut rule = build_cloud_armor_rule(
                slot.priority,
                &self.project_suffix,
                slot.index,
                &slot.values,
                self.expected_attribute(),
            );
            if by_index
                .get(&slot.index)
                .is_some_and(|r| r.state == OwnRuleState::TurnedOff)
            {
                if let Some(obj) = rule.as_object_mut() {
                    obj.insert("preview".to_string(), json!(true));
                }
            }
            rule
        };

        for slot in &plan.emptied {
            let step: Result<(), ApiError> = async {
                if self.is_still_own(slot.priority, slot.index).await? {
                    self.api.remove_rule(&self.policy, slot.priority).await?;
                }
                Ok(())
            }
            .await;
            if let Err(err) = step {
                failed.insert(slot.index, self.explain_failure(&err, true));
                written_slots.push(slot.clone());
            }
        }

        let created_set: HashSet<i64> = plan.created.iter().map(|s| s.index).collect();
        let mut patch_set: HashSet<i64> = plan.changed.iter().map(|s| s.index).collect();
        for slot in &plan.slots {
            if by_index
                .get(&slot.index)
                .is_some_and(|r| r.state == OwnRuleState::ToRewrite)
            {
                patch_set.insert(slot.index);
            }
        }

        for slot in &plan.slots {
            let is_new = created_set.contains(&slot.index);
            let is_patched = patch_set.contains(&slot.index);
            if !is_new && !is_patched {
                written_slots.push(slot.clone());
                continue;
            }
            let rule_json = build(slot);
            let step: Result<(), ApiError> = if is_new {
                self.api.add_rule(&self.policy, &rule_json).await
            } else {
                async {
                    if self.is_still_own(slot.priority, slot.index).await? {
                        self.api
                            .patch_rule(&self.policy, slot.priority, &rule_json)
                            .await?;
                    }
                    Ok(())
                }
                .await
            };
            match step {
                Ok(()) => written_slots.push(slot.clone()),
                Err(err) => {
                    failed.insert(slot.index, self.explain_failure(&err, true));
                    if let Some(before) = by_index.get(&slot.index) {
                        written_slots.push(CloudWafValueSlot {
                            index: before.index,
                            priority: before.priority,
                            values: before.values.clone(),
                            is_frozen: slot.is_frozen,
                        });
                    }
                }
            }
        }

        self.cached = None;
        if !add.is_empty() {
            self.is_waiting_for_priority = plan
                .added
                .iter()
                .any(|a| a.refusal == Some(CloudWafSlotRefusal::NoFreePriority));
        }

        let meant: HashMap<i64, Vec<String>> = self
            .record
            .as_ref()
            .map(|r| {
                r.rules
                    .iter()
                    .map(|rule| (rule.index, rule.values.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut next_rules: Vec<CloudArmorRecordedRule> = written_slots
            .iter()
            .map(|s| CloudArmorRecordedRule {
                index: s.index,
                priority: s.priority,
                values: s.values.clone(),
            })
            .collect();
        for rule in &read.own {
            if rule.state == OwnRuleState::Changed {
                let source = meant.get(&rule.index).unwrap_or(&rule.values);
                next_rules.push(CloudArmorRecordedRule {
                    index: rule.index,
                    priority: rule.priority,
                    values: source
                        .iter()
                        .filter(|v| !removing.contains(&value_key(v)))
                        .cloned()
                        .collect(),
                });
            }
        }
        for del in &read.deleted {
            let kept: Vec<String> = del
                .values
                .iter()
                .filter(|v| !removing.contains(&value_key(v)))
                .cloned()
                .collect();
            if !kept.is_empty() {
                next_rules.push(CloudArmorRecordedRule {
                    index: del.index,
                    priority: del.priority,
                    values: kept,
                });
            }
        }
        next_rules.sort_by_key(|r| r.index);

        let next_index = plan
            .slots
            .iter()
            .map(|s| s.index + 1)
            .fold(self.record.as_ref().map_or(1, |r| r.next_index), i64::max);
        let mut d = self.details();
        d.attribute = if failed.is_empty() {
            self.expected_attribute().to_string()
        } else {
            self.record.as_ref().map_or_else(
                || self.expected_attribute().to_string(),
                |r| r.attribute.clone(),
            )
        };
        d.rules = next_rules;
        d.next_index = next_index;
        self.record = Some(d);

        let added_out = plan
            .added
            .iter()
            .map(|a| {
                if !a.is_done {
                    return CloudArmorWriteResult {
                        value: a.value.clone(),
                        is_done: false,
                        holder: None,
                        reason: a.refusal.map(|r| self.no_room_reason(&read, r)),
                    };
                }
                if let Some(reason) = a.slot_index.and_then(|i| failed.get(&i)) {
                    return CloudArmorWriteResult {
                        value: a.value.clone(),
                        is_done: false,
                        holder: None,
                        reason: Some(reason.clone()),
                    };
                }
                let prio = a.slot_index.and_then(|idx| {
                    plan.slots
                        .iter()
                        .find(|s| s.index == idx)
                        .map(|s| s.priority.to_string())
                });
                CloudArmorWriteResult {
                    value: a.value.clone(),
                    is_done: true,
                    holder: Some(format!("priority {}", prio.unwrap_or_default())),
                    reason: None,
                }
            })
            .collect();

        let removed_out = remove
            .iter()
            .map(|v| {
                let k = value_key(v);
                let holder = read
                    .own
                    .iter()
                    .find(|r| r.values.iter().any(|c| value_key(c) == k));
                if let Some(reason) = holder.and_then(|h| failed.get(&h.index)) {
                    CloudArmorWriteResult {
                        value: v.clone(),
                        is_done: false,
                        holder: None,
                        reason: Some(reason.clone()),
                    }
                } else {
                    CloudArmorWriteResult {
                        value: v.clone(),
                        is_done: true,
                        holder: None,
                        reason: None,
                    }
                }
            })
            .collect();

        Ok((added_out, removed_out))
    }

    /// Rewrites rules if `clientAddress` changed (`rewriteIfNeeded`).
    pub async fn rewrite_if_needed(&mut self) -> Result<bool, CloudArmorError> {
        if self.record.is_none() {
            return Ok(false);
        }
        let read = self.read(false).await?;
        if self.mode() == CloudArmorMode::AddressGroups {
            if let Some(gr) = &read.group_rule {
                if gr.state == OwnRuleState::ToRewrite {
                    self.write_group_rule(gr.priority, true).await?;
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if !read.own.iter().any(|r| r.state == OwnRuleState::ToRewrite) {
            return Ok(false);
        }
        let _ = self.change_rules(&[], &[]).await?;
        Ok(true)
    }

    /// Restores drifted / deleted rules or address groups (`putBack`).
    pub async fn put_back(&mut self) -> Result<CloudArmorState, CloudArmorError> {
        let read = self.read(true).await?;
        if self.mode() == CloudArmorMode::AddressGroups {
            if let Some(gr) = &read.group_rule {
                if matches!(gr.state, OwnRuleState::TurnedOff | OwnRuleState::Changed) {
                    self.write_group_rule(gr.priority, true).await?;
                }
            }
            self.ensure_groups_and_rule(true).await?;
            return self.read_state(true).await;
        }

        let mut free = read.free_priorities.clone();
        let recorded: HashMap<i64, Vec<String>> = self
            .record
            .as_ref()
            .map(|r| {
                r.rules
                    .iter()
                    .map(|rule| (rule.index, rule.values.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut written = Vec::new();
        let mut still_deleted = Vec::new();

        for rule in &read.own {
            let is_restored = matches!(rule.state, OwnRuleState::TurnedOff | OwnRuleState::Changed);
            let meant = recorded.get(&rule.index);
            let values = if is_restored {
                meant.cloned().unwrap_or_else(|| rule.values.clone())
            } else if !rule.values.is_empty() {
                rule.values.clone()
            } else {
                meant.cloned().unwrap_or_default()
            };
            if is_restored {
                let built = build_cloud_armor_rule(
                    rule.priority,
                    &self.project_suffix,
                    rule.index,
                    &values,
                    self.expected_attribute(),
                );
                self.api
                    .patch_rule(&self.policy, rule.priority, &built)
                    .await
                    .map_err(|e| CloudArmorError::new(self.explain_failure(&e, true)))?;
            }
            written.push(CloudArmorRecordedRule {
                index: rule.index,
                priority: rule.priority,
                values,
            });
        }

        for rule in &read.deleted {
            if rule.values.is_empty() {
                continue;
            }
            let picked = if let Some(pos) = free.iter().position(|&p| p == rule.priority) {
                Some(free.remove(pos))
            } else if !free.is_empty() {
                Some(free.remove(0))
            } else {
                None
            };
            let Some(priority) = picked else {
                still_deleted.push(rule.clone());
                continue;
            };
            let built = build_cloud_armor_rule(
                priority,
                &self.project_suffix,
                rule.index,
                &rule.values,
                self.expected_attribute(),
            );
            self.api
                .add_rule(&self.policy, &built)
                .await
                .map_err(|e| CloudArmorError::new(self.explain_failure(&e, true)))?;
            written.push(CloudArmorRecordedRule {
                index: rule.index,
                priority,
                values: rule.values.clone(),
            });
        }

        self.cached = None;
        self.is_waiting_for_priority = !still_deleted.is_empty();
        written.extend(still_deleted);
        written.sort_by_key(|r| r.index);
        let mut d = self.details();
        d.attribute = self.expected_attribute().to_string();
        d.rules = written;
        self.record = Some(d);
        self.read_state(true).await
    }

    /// Removes all of OneUptime's rules from the policy (`removeAll`).
    pub async fn remove_all(&mut self) -> Result<(), CloudArmorError> {
        let read = self.read(true).await?;
        let mut items: Vec<(i64, Option<i64>)> = read
            .own
            .iter()
            .map(|r| (r.priority, Some(r.index)))
            .collect();
        if let Some(gr) = &read.group_rule {
            items.push((gr.priority, None));
        }
        for (priority, index) in items {
            let step: Result<(), ApiError> = async {
                let Some(rule) = self.api.get_rule(&self.policy, priority).await? else {
                    return Ok(());
                };
                let desc = rule
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let is_own = match index {
                    None => is_cloud_armor_group_rule(desc, &self.project_suffix),
                    Some(idx) => {
                        read_cloud_armor_rule_index(desc, &self.project_suffix) == Some(idx)
                    }
                };
                if is_own {
                    self.api.remove_rule(&self.policy, priority).await?;
                }
                Ok(())
            }
            .await;
            step.map_err(|e| CloudArmorError::new(self.explain_failure(&e, true)))?;
        }
        self.cached = None;
        let mut d = self.details();
        d.rules.clear();
        d.drift.clear();
        d.group_rule_priority = None;
        self.record = Some(d);
        Ok(())
    }

    /// Deletes the project's shared address groups (`removeGroups`).
    /// Returns names of groups that could not be deleted (still referenced).
    pub async fn remove_groups(&mut self) -> Vec<String> {
        let names = self.group_names();
        let mut left = Vec::new();
        for name in [names.ipv4, names.ipv6] {
            if self
                .api
                .delete_address_group(&self.policy.project, "global", &name)
                .await
                .is_err()
            {
                left.push(name);
            }
        }
        self.groups_cache = None;
        left
    }

    async fn read_would_be_mode(&mut self) -> Option<CloudArmorMode> {
        let tier = self.api.get_project_tier(&self.policy.project).await.ok()?;
        let read = self.read(false).await.ok()?;
        Some(choose_cloud_armor_mode(
            &tier,
            &read.policy_type,
            self.policy.region.as_deref(),
        ))
    }

    /// Checks whether the connection's service account has required IAM permissions (`checkAccess`).
    pub async fn check_access(&mut self) -> Result<Vec<PermissionCheck>, CloudError> {
        let mode = match &self.record {
            Some(r) => Some(r.mode),
            None => self.read_would_be_mode().await,
        };
        let wanted = cloud_armor_required_permissions(self.policy.region.as_deref(), mode);
        let granted = self
            .api
            .test_permissions(&self.policy.project, &wanted)
            .await
            .map_err(|e| match e {
                ApiError::Cloud(c) => c,
                ApiError::Operation { message } => CloudError::settings(message),
            })?;
        Ok(wanted
            .into_iter()
            .map(|p| PermissionCheck {
                permission: p.to_string(),
                is_granted: granted.contains(p),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_domain_core::cloud_savings::aws::AwsKeys;
    use uuid::Uuid;

    #[test]
    fn explain_failure_classifies_quota_auth_missing_operation_and_read_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let clouds = Arc::new(Clouds::local(
            "http://127.0.0.1:1",
            AwsKeys {
                access_key_id: "k".to_string(),
                secret_access_key: "s".to_string(),
                session_token: None,
            },
        )?);
        let settings = ConnectionSettings::from_row(
            Uuid::new_v4(),
            Uuid::new_v4(),
            "gcp",
            Some(&json!({ "wafBlocklist": "rule" })),
            &ou_crypto::encrypt(r#"{"serviceAccountJson":"{}"}"#, "test-secret"),
            "test-secret",
            None,
        )
        .map_err(|e| e.message)?;
        let policy = CloudArmorPolicyRef {
            id: "projects/acme/global/securityPolicies/edge".to_string(),
            project: "acme".to_string(),
            region: None,
            name: "edge".to_string(),
        };
        let blocklist = CloudArmorPolicyBlocklist::new(
            clouds,
            settings,
            policy,
            "Edge Armor".to_string(),
            "1a2b3c4d".to_string(),
            ClientAddress::SourceIp,
            None,
        );

        assert_eq!(
            blocklist
                .explain_failure(
                    &ApiError::Cloud(CloudError::from_status(
                        "Quota exceeded for security policy rules",
                        403,
                        String::new()
                    )),
                    true
                )
                .template,
            cloud_waf_reasons::QUOTA_USED_UP
        );
        assert_eq!(
            blocklist
                .explain_failure(
                    &ApiError::Cloud(CloudError::from_status("forbidden", 403, String::new())),
                    true
                )
                .template,
            cloud_waf_reasons::MAY_NOT_WRITE
        );
        assert_eq!(
            blocklist
                .explain_failure(
                    &ApiError::Cloud(CloudError::from_status("forbidden", 403, String::new())),
                    false
                )
                .template,
            cloud_waf_reasons::MAY_NOT_READ
        );
        assert_eq!(
            blocklist
                .explain_failure(
                    &ApiError::Cloud(CloudError::from_status("not found", 404, String::new())),
                    false
                )
                .template,
            cloud_waf_reasons::POLICY_NOT_FOUND
        );
        assert_eq!(
            blocklist
                .explain_failure(
                    &ApiError::Operation {
                        message: "operation failed".to_string()
                    },
                    false
                )
                .template,
            cloud_waf_reasons::REFUSED
        );
        assert_eq!(
            blocklist
                .explain_failure(
                    &ApiError::Cloud(CloudError::from_status("upstream 500", 500, String::new())),
                    true
                )
                .template,
            cloud_waf_reasons::REFUSED
        );
        assert_eq!(
            blocklist
                .explain_failure(
                    &ApiError::Cloud(CloudError::from_status("upstream 500", 500, String::new())),
                    false
                )
                .template,
            cloud_waf_reasons::COULD_NOT_READ
        );
        Ok(())
    }
}
