//! Azure Application Gateway & Front Door WAF policy blocklist keeper (`AzureWafBlocklist.ts`).

use super::types::{
    analyze_azure_waf_policy, azure_waf_rule_name, build_azure_waf_policy_write,
    build_azure_waf_rule, cloud_waf_reason, cloud_waf_reasons, is_azure_action_permitted,
    plan_slots, to_azure_waf_address, value_key, AzureWafOwnRule, AzureWafOwnRuleState,
    AzureWafPolicyAnalysis, AzureWafPolicyKind, AzureWafPolicyRef, AzureWafRecordedRule,
    AzureWafRuleDetails, AzureWafRuleDrift, ClientAddress, CloudWafSlotRefusal, CloudWafStatus,
    CloudWafValueSlot, SecurityBlockReason, AZURE_WAF_HIGHEST_PRIORITY, AZURE_WAF_LOWEST_PRIORITY,
    AZURE_WAF_MAX_ONEUPTIME_RULES,
};
use http::Method;
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings};
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

/// Max write attempts when Azure answers 412 Precondition Failed (`AZURE_WAF_WRITE_ATTEMPTS`).
pub const AZURE_WAF_WRITE_ATTEMPTS: usize = 3;
/// ARM API version for `Microsoft.Authorization/permissions` (`AZURE_PERMISSIONS_API_VERSION`).
pub const AZURE_PERMISSIONS_API_VERSION: &str = "2022-04-01";

/// Structured error carrying a localized `SecurityBlockReason` (`AzureWafError`).
#[derive(Debug, Clone)]
pub struct AzureWafError {
    /// Localized reason.
    pub reason: SecurityBlockReason,
}

impl AzureWafError {
    /// Wraps a reason.
    pub fn new(reason: SecurityBlockReason) -> Self {
        Self { reason }
    }
}

impl fmt::Display for AzureWafError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason.fill_english())
    }
}

/// One address held in an Azure WAF policy (`AzureWafHeld`).
#[derive(Debug, Clone)]
pub struct AzureWafHeld {
    /// Canonical address/CIDR.
    pub value: String,
    /// Holding custom rule name.
    pub rule: String,
    /// True while Azure is still provisioning the policy.
    pub is_propagating: bool,
    /// Why the entry is not currently enforced, if applicable.
    pub not_in_force: Option<SecurityBlockReason>,
}

/// Policy state returned by `read_state` / `put_back` (`AzureWafState`).
#[derive(Debug, Clone)]
pub struct AzureWafState {
    /// Status recorded on `SecurityBlockCloudWaf`.
    pub status: CloudWafStatus,
    /// Localized status reason when not enforcing.
    pub reason: Option<SecurityBlockReason>,
    /// Held entries.
    pub held: Vec<AzureWafHeld>,
    /// Updated `ruleDetails`.
    pub details: AzureWafRuleDetails,
    /// Max addresses this policy can hold for OneUptime.
    pub capacity: usize,
    /// Localized full/no-free-priority reason.
    pub full_reason: SecurityBlockReason,
}

/// Per-value outcome of `change` (`AzureWafWriteResult`).
#[derive(Debug, Clone)]
pub struct AzureWafWriteResult {
    /// Requested value.
    pub value: String,
    /// Whether applied/removed.
    pub is_done: bool,
    /// Rule name when applied.
    pub rule: Option<String>,
    /// Failure reason when `!is_done`.
    pub reason: Option<SecurityBlockReason>,
}

/// One permission check result (`checkAccess`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionCheck {
    /// Permission / action name.
    pub permission: String,
    /// Whether granted on the target scope.
    pub is_granted: bool,
}

#[derive(Debug, Clone)]
struct PolicyRead {
    policy: Value,
    analysis: AzureWafPolicyAnalysis,
}

/// Extracts Azure's error message from a `CloudError` (`readAzureError`).
pub fn read_azure_error(error: &CloudError) -> String {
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

/// Keeper for OneUptime's rules in one Azure WAF policy (`AzureWafPolicyBlocklist`).
#[derive(Debug)]
pub struct AzureWafPolicyBlocklist {
    clouds: Arc<Clouds>,
    settings: ConnectionSettings,
    policy: AzureWafPolicyRef,
    display_name: String,
    project_suffix: String,
    client_address: ClientAddress,
    cached: Option<PolicyRead>,
    record: Option<AzureWafRuleDetails>,
    is_waiting_for_priority: bool,
}

impl AzureWafPolicyBlocklist {
    /// Creates a keeper for `policy`.
    pub fn new(
        clouds: Arc<Clouds>,
        settings: ConnectionSettings,
        policy: AzureWafPolicyRef,
        display_name: String,
        project_suffix: String,
        client_address: ClientAddress,
        details: Option<AzureWafRuleDetails>,
    ) -> Self {
        let is_waiting_for_priority = details.as_ref().is_some_and(|d| d.is_waiting_for_priority);
        Self {
            clouds,
            settings,
            policy,
            display_name,
            project_suffix,
            client_address,
            cached: None,
            record: details,
            is_waiting_for_priority,
        }
    }

    /// Policy kind (`ApplicationGateway` or `FrontDoor`).
    pub const fn kind(&self) -> AzureWafPolicyKind {
        self.policy.kind
    }

    fn expected_variable(&self) -> &'static str {
        self.policy.kind.match_variable(self.client_address)
    }

    fn policy_path(&self) -> String {
        format!(
            "{}?api-version={}",
            self.policy.id,
            self.policy.kind.api_version()
        )
    }

    fn policy_name(&self) -> &str {
        if self.display_name.is_empty() {
            &self.policy.name
        } else {
            &self.display_name
        }
    }

    fn explain_read_failure(&self, error: &CloudError) -> AzureWafError {
        let policy = self.policy_name();
        let reason = match error.status {
            Some(403) => cloud_waf_reason(
                cloud_waf_reasons::MAY_NOT_READ,
                [
                    ("policy", policy.to_string()),
                    ("permission", self.kind().required_actions()[0].clone()),
                ],
                std::iter::empty::<(&str, f64)>(),
            ),
            Some(404) => cloud_waf_reason(
                cloud_waf_reasons::POLICY_NOT_FOUND,
                [("policy", policy.to_string())],
                std::iter::empty::<(&str, f64)>(),
            ),
            _ => cloud_waf_reason(
                cloud_waf_reasons::COULD_NOT_READ,
                [
                    ("policy", policy.to_string()),
                    ("error", read_azure_error(error)),
                ],
                std::iter::empty::<(&str, f64)>(),
            ),
        };
        AzureWafError::new(reason)
    }

    fn explain_write_failure(&self, error: &CloudError) -> SecurityBlockReason {
        let policy = self.policy_name();
        match error.status {
            Some(403) => cloud_waf_reason(
                cloud_waf_reasons::MAY_NOT_WRITE,
                [
                    ("policy", policy.to_string()),
                    ("permission", self.kind().required_actions()[1].clone()),
                ],
                std::iter::empty::<(&str, f64)>(),
            ),
            Some(404) => cloud_waf_reason(
                cloud_waf_reasons::POLICY_NOT_FOUND,
                [("policy", policy.to_string())],
                std::iter::empty::<(&str, f64)>(),
            ),
            Some(409) => cloud_waf_reason(
                cloud_waf_reasons::BUSY,
                [("policy", policy.to_string())],
                std::iter::empty::<(&str, f64)>(),
            ),
            _ => cloud_waf_reason(
                cloud_waf_reasons::REFUSED,
                [
                    ("policy", policy.to_string()),
                    ("cloud", "Azure".to_string()),
                    ("error", read_azure_error(error)),
                ],
                std::iter::empty::<(&str, f64)>(),
            ),
        }
    }

    async fn read(&mut self, force: bool) -> Result<PolicyRead, AzureWafError> {
        if !force {
            if let Some(cached) = &self.cached {
                return Ok(cached.clone());
            }
        }
        let path = self.policy_path();
        let policy = self
            .clouds
            .azure_arm_request(
                &self.settings,
                Method::GET,
                &path,
                None,
                None,
                "WAF policy request",
            )
            .await
            .map_err(|e| self.explain_read_failure(&e))?;
        let analysis = analyze_azure_waf_policy(
            self.kind(),
            &policy,
            &self.project_suffix,
            self.expected_variable(),
            self.record.as_ref(),
        );
        let read = PolicyRead { policy, analysis };
        self.cached = Some(read.clone());
        Ok(read)
    }

    /// Current `AzureWafRuleDetails` merged with latest policy facts (`getDetails`).
    pub fn details(&self) -> AzureWafRuleDetails {
        let base = self.record.clone().unwrap_or_else(|| AzureWafRuleDetails {
            kind: self.kind(),
            match_variable: self.expected_variable().to_string(),
            addresses_per_rule: self
                .cached
                .as_ref()
                .map_or(0, |r| r.analysis.facts.addresses_per_rule),
            max_rules: self
                .cached
                .as_ref()
                .map_or(AZURE_WAF_MAX_ONEUPTIME_RULES, |r| r.analysis.max_rules),
            rules: Vec::new(),
            next_index: 1,
            drift: Vec::new(),
            free_priorities: Vec::new(),
            is_waiting_for_priority: false,
            policy_enabled: true,
            policy_mode: "Prevention".to_string(),
            policy_attached: true,
            policy_provisioning_state: String::new(),
            policy_sku_name: String::new(),
        });
        let Some(read) = &self.cached else {
            return AzureWafRuleDetails {
                is_waiting_for_priority: self.is_waiting_for_priority,
                ..base
            };
        };
        let a = &read.analysis;
        let mut drift: Vec<(String, AzureWafRuleDrift)> = a
            .own
            .iter()
            .filter_map(|r| match r.state {
                AzureWafOwnRuleState::TurnedOff => {
                    Some((r.name.clone(), AzureWafRuleDrift::TurnedOff))
                }
                AzureWafOwnRuleState::Changed => Some((r.name.clone(), AzureWafRuleDrift::Changed)),
                _ => None,
            })
            .collect();
        for del in &a.deleted {
            drift.push((del.name.clone(), AzureWafRuleDrift::Deleted));
        }
        AzureWafRuleDetails {
            kind: self.kind(),
            match_variable: base.match_variable,
            addresses_per_rule: a.facts.addresses_per_rule,
            max_rules: a.max_rules,
            rules: base.rules,
            next_index: base.next_index.max(a.next_index),
            drift,
            free_priorities: a.free_priorities.clone(),
            is_waiting_for_priority: self.is_waiting_for_priority,
            policy_enabled: a.facts.is_enabled,
            policy_mode: a.facts.mode.clone(),
            policy_attached: a.facts.is_attached,
            policy_provisioning_state: a.facts.provisioning_state.clone(),
            policy_sku_name: a.facts.sku_name.clone(),
        }
    }

    fn policy_not_in_force(
        &self,
        analysis: &AzureWafPolicyAnalysis,
    ) -> Option<SecurityBlockReason> {
        let f = &analysis.facts;
        let policy = self.policy_name();
        let resource_state = f.resource_state.to_lowercase();
        if !f.is_enabled || resource_state == "disabled" || resource_state == "disabling" {
            return Some(cloud_waf_reason(
                cloud_waf_reasons::POLICY_TURNED_OFF,
                [("policy", policy)],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        if f.mode.eq_ignore_ascii_case("detection") {
            return Some(cloud_waf_reason(
                cloud_waf_reasons::POLICY_IN_DETECTION,
                [("policy", policy)],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        if !f.is_attached {
            let tpl = if self.kind() == AzureWafPolicyKind::ApplicationGateway {
                cloud_waf_reasons::GATEWAY_POLICY_NOT_ATTACHED
            } else {
                cloud_waf_reasons::FRONT_DOOR_POLICY_NOT_ATTACHED
            };
            return Some(cloud_waf_reason(
                tpl,
                [("policy", policy)],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        if f.provisioning_state.eq_ignore_ascii_case("failed") {
            return Some(cloud_waf_reason(
                cloud_waf_reasons::PROVISIONING_FAILED,
                [("policy", policy)],
                std::iter::empty::<(&str, f64)>(),
            ));
        }
        None
    }

    fn is_applying(analysis: &AzureWafPolicyAnalysis) -> bool {
        let s = analysis.facts.provisioning_state.to_lowercase();
        !s.is_empty() && s != "succeeded" && s != "failed"
    }

    fn rule_reason(&self, drift: AzureWafRuleDrift, rule: &str) -> SecurityBlockReason {
        let tpl = match drift {
            AzureWafRuleDrift::TurnedOff => cloud_waf_reasons::RULE_TURNED_OFF,
            AzureWafRuleDrift::Changed => cloud_waf_reasons::RULE_CHANGED,
            AzureWafRuleDrift::Deleted => cloud_waf_reasons::RULE_DELETED,
        };
        cloud_waf_reason(
            tpl,
            [("policy", self.policy_name()), ("rule", rule)],
            std::iter::empty::<(&str, f64)>(),
        )
    }

    fn no_room_reason(
        &self,
        analysis: &AzureWafPolicyAnalysis,
        refusal: CloudWafSlotRefusal,
    ) -> SecurityBlockReason {
        let policy = self.policy_name();
        if refusal == CloudWafSlotRefusal::Full {
            return cloud_waf_reason(
                cloud_waf_reasons::FULL,
                [("policy", policy)],
                [(
                    "addresses",
                    (analysis.max_rules * analysis.facts.addresses_per_rule) as f64,
                )],
            );
        }
        match analysis.pass_priority {
            None => cloud_waf_reason(
                cloud_waf_reasons::NO_FREE_PRIORITY_AT_ALL,
                [
                    ("policy", policy.to_string()),
                    ("lowest", AZURE_WAF_LOWEST_PRIORITY.to_string()),
                    ("highest", AZURE_WAF_HIGHEST_PRIORITY.to_string()),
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

    /// Reads policy status, held addresses, capacity, and drift (`readState`).
    pub async fn read_state(&mut self, force: bool) -> Result<AzureWafState, AzureWafError> {
        let read = self.read(force).await?;
        let analysis = &read.analysis;
        let policy_reason = self.policy_not_in_force(analysis);
        let is_applying = Self::is_applying(analysis);
        let mut held = Vec::new();
        let mut drift: Option<SecurityBlockReason> = None;

        for rule in &analysis.own {
            let rule_drift = match rule.state {
                AzureWafOwnRuleState::TurnedOff => Some(AzureWafRuleDrift::TurnedOff),
                AzureWafOwnRuleState::Changed => Some(AzureWafRuleDrift::Changed),
                _ => None,
            };
            let rule_reason = rule_drift.map(|d| self.rule_reason(d, &rule.name));
            if drift.is_none() {
                drift = rule_reason.clone();
            }
            for value in &rule.values {
                held.push(AzureWafHeld {
                    value: value.clone(),
                    rule: rule.name.clone(),
                    is_propagating: is_applying,
                    not_in_force: policy_reason.clone().or_else(|| rule_reason.clone()),
                });
            }
        }

        for rule in &analysis.deleted {
            let rule_reason = self.rule_reason(AzureWafRuleDrift::Deleted, &rule.name);
            if drift.is_none() {
                drift = Some(rule_reason.clone());
            }
            for value in &rule.values {
                held.push(AzureWafHeld {
                    value: value.clone(),
                    rule: rule.name.clone(),
                    is_propagating: false,
                    not_in_force: Some(rule_reason.clone()),
                });
            }
        }

        let own_rules = analysis.own.len() + analysis.deleted.len();
        let addable = analysis
            .free_priorities
            .len()
            .min(analysis.max_rules.saturating_sub(own_rules));
        let is_stuck = own_rules == 0 && analysis.free_priorities.is_empty();

        let (status, reason) = if let Some(r) = policy_reason {
            (CloudWafStatus::Failed, Some(r))
        } else if let Some(r) = drift {
            (CloudWafStatus::Drifted, Some(r))
        } else if is_stuck || (self.is_waiting_for_priority && analysis.free_priorities.is_empty())
        {
            (
                CloudWafStatus::NoFreePriority,
                Some(self.no_room_reason(analysis, CloudWafSlotRefusal::NoFreePriority)),
            )
        } else if is_applying {
            (
                CloudWafStatus::Applying,
                Some(cloud_waf_reason(
                    cloud_waf_reasons::APPLYING,
                    [("policy", self.policy_name())],
                    std::iter::empty::<(&str, f64)>(),
                )),
            )
        } else {
            (CloudWafStatus::Enforcing, None)
        };

        let full_reason = self.no_room_reason(
            analysis,
            if addable == 0 && analysis.free_priorities.is_empty() {
                CloudWafSlotRefusal::NoFreePriority
            } else {
                CloudWafSlotRefusal::Full
            },
        );

        Ok(AzureWafState {
            status,
            reason,
            held,
            details: self.details(),
            capacity: analysis.facts.addresses_per_rule * (own_rules + addable),
            full_reason,
        })
    }

    fn build_rules(
        &self,
        analysis: &AzureWafPolicyAnalysis,
        slots: &[CloudWafValueSlot],
        restore: &HashSet<i64>,
    ) -> Vec<Value> {
        let by_index: HashMap<i64, &AzureWafOwnRule> =
            analysis.own.iter().map(|r| (r.index, r)).collect();
        let mut rules = analysis.others.clone();
        let mut written = HashSet::new();

        for slot in slots {
            let live = by_index.get(&slot.index).copied();
            let is_restored = restore.contains(&slot.index);
            written.insert(slot.index);
            if let Some(live_rule) = live {
                if !is_restored && live_rule.state == AzureWafOwnRuleState::Changed {
                    rules.push(live_rule.json.clone());
                    continue;
                }
            }
            let mut built = build_azure_waf_rule(
                self.kind(),
                &azure_waf_rule_name(&self.project_suffix, slot.index),
                slot.priority,
                &slot.values,
                self.expected_variable(),
            );
            if let Some(live_rule) = live {
                if !is_restored && live_rule.state == AzureWafOwnRuleState::TurnedOff {
                    if let Some(obj) = built.as_object_mut() {
                        let key = if self.kind() == AzureWafPolicyKind::ApplicationGateway {
                            "state"
                        } else {
                            "enabledState"
                        };
                        obj.insert(key.to_string(), Value::String("Disabled".to_string()));
                    }
                }
            }
            rules.push(built);
        }

        for rule in &analysis.own {
            if !written.contains(&rule.index) && rule.state == AzureWafOwnRuleState::Changed {
                rules.push(rule.json.clone());
            }
        }
        rules
    }

    fn record_write(
        &mut self,
        analysis: &AzureWafPolicyAnalysis,
        slots: &[CloudWafValueSlot],
        deleted: &[AzureWafRecordedRule],
        removing: &HashSet<String>,
    ) {
        let before: HashMap<i64, Vec<String>> = self
            .record
            .as_ref()
            .map(|r| {
                r.rules
                    .iter()
                    .map(|rule| (rule.index, rule.values.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut rules: Vec<AzureWafRecordedRule> = slots
            .iter()
            .map(|s| AzureWafRecordedRule {
                index: s.index,
                name: azure_waf_rule_name(&self.project_suffix, s.index),
                priority: s.priority,
                values: s.values.clone(),
            })
            .collect();
        let slot_indices: HashSet<i64> = slots.iter().map(|s| s.index).collect();
        for rule in &analysis.own {
            if rule.state == AzureWafOwnRuleState::Changed && !slot_indices.contains(&rule.index) {
                let source = before.get(&rule.index).unwrap_or(&rule.values);
                rules.push(AzureWafRecordedRule {
                    index: rule.index,
                    name: rule.name.clone(),
                    priority: rule.priority,
                    values: source
                        .iter()
                        .filter(|v| !removing.contains(&value_key(v)))
                        .cloned()
                        .collect(),
                });
            }
        }
        for del in deleted {
            if !del.values.is_empty() {
                rules.push(del.clone());
            }
        }
        rules.sort_by_key(|r| r.index);
        let max_next = rules
            .iter()
            .map(|r| r.index + 1)
            .fold(analysis.next_index, i64::max);
        let mut next_details = self.details();
        next_details.match_variable = self.expected_variable().to_string();
        next_details.rules = rules;
        next_details.next_index = max_next;
        self.record = Some(next_details);
    }

    async fn write_policy(
        &mut self,
        read: &PolicyRead,
        custom_rules: &[Value],
    ) -> Result<(), CloudError> {
        let body = build_azure_waf_policy_write(self.kind(), &read.policy, custom_rules.to_vec());
        let path = self.policy_path();
        let etag =
            (!read.analysis.facts.etag.is_empty()).then_some(read.analysis.facts.etag.as_str());
        self.clouds
            .azure_arm_request(
                &self.settings,
                Method::PUT,
                &path,
                Some(&body),
                etag,
                "WAF policy update",
            )
            .await?;
        self.cached = None;
        Ok(())
    }

    /// Applies additions and removals in one atomic ARM PUT with 412 ETag retries (`change`).
    pub async fn change(
        &mut self,
        add: &[String],
        remove: &[String],
    ) -> (Vec<AzureWafWriteResult>, Vec<AzureWafWriteResult>) {
        let removing: HashSet<String> = remove.iter().map(|v| value_key(v)).collect();
        let mut addable = Vec::new();
        let mut refused = Vec::new();
        for value in add {
            if to_azure_waf_address(self.kind(), value).is_some() {
                addable.push(value.clone());
            } else {
                let reason = if self.kind() == AzureWafPolicyKind::ApplicationGateway {
                    cloud_waf_reason(
                        cloud_waf_reasons::IPV4_ONLY,
                        [("value", value.as_str())],
                        std::iter::empty::<(&str, f64)>(),
                    )
                } else {
                    cloud_waf_reason(
                        cloud_waf_reasons::NOT_AN_ADDRESS,
                        [("product", "Azure WAF")],
                        std::iter::empty::<(&str, f64)>(),
                    )
                };
                refused.push(AzureWafWriteResult {
                    value: value.clone(),
                    is_done: false,
                    rule: None,
                    reason: Some(reason),
                });
            }
        }

        let fail_all = |reason: SecurityBlockReason| {
            let mut added_out: Vec<AzureWafWriteResult> = addable
                .iter()
                .map(|v| AzureWafWriteResult {
                    value: v.clone(),
                    is_done: false,
                    rule: None,
                    reason: Some(reason.clone()),
                })
                .collect();
            added_out.extend(refused.clone());
            let removed_out = remove
                .iter()
                .map(|v| AzureWafWriteResult {
                    value: v.clone(),
                    is_done: false,
                    rule: None,
                    reason: Some(reason.clone()),
                })
                .collect();
            (added_out, removed_out)
        };

        for attempt in 1..=AZURE_WAF_WRITE_ATTEMPTS {
            let read = match self.read(attempt > 1).await {
                Ok(r) => r,
                Err(err) => return fail_all(err.reason),
            };
            let analysis = &read.analysis;
            let slots: Vec<CloudWafValueSlot> = analysis
                .own
                .iter()
                .filter(|r| r.state != AzureWafOwnRuleState::Changed)
                .map(|r| CloudWafValueSlot {
                    index: r.index,
                    priority: r.priority,
                    values: r.values.clone(),
                    is_frozen: r.state == AzureWafOwnRuleState::TurnedOff,
                })
                .collect();
            let changed_rules = analysis
                .own
                .iter()
                .filter(|r| r.state == AzureWafOwnRuleState::Changed)
                .count();
            let max_slots = analysis
                .max_rules
                .saturating_sub(analysis.deleted.len() + changed_rules);
            let plan = plan_slots(
                &slots,
                &addable,
                remove,
                analysis.facts.addresses_per_rule,
                max_slots,
                &analysis.free_priorities,
                Some(analysis.next_index),
            );
            let deleted: Vec<AzureWafRecordedRule> = analysis
                .deleted
                .iter()
                .map(|r| AzureWafRecordedRule {
                    index: r.index,
                    name: r.name.clone(),
                    priority: r.priority,
                    values: r
                        .values
                        .iter()
                        .filter(|v| !removing.contains(&value_key(v)))
                        .cloned()
                        .collect(),
                })
                .collect();
            let needs_rewrite = analysis
                .own
                .iter()
                .any(|r| r.state == AzureWafOwnRuleState::ToRewrite);

            let mut added_out: Vec<AzureWafWriteResult> = plan
                .added
                .iter()
                .map(|a| {
                    if a.is_done {
                        AzureWafWriteResult {
                            value: a.value.clone(),
                            is_done: true,
                            rule: a
                                .slot_index
                                .map(|idx| azure_waf_rule_name(&self.project_suffix, idx)),
                            reason: None,
                        }
                    } else {
                        AzureWafWriteResult {
                            value: a.value.clone(),
                            is_done: false,
                            rule: None,
                            reason: a
                                .refusal
                                .map(|refusal| self.no_room_reason(analysis, refusal)),
                        }
                    }
                })
                .collect();
            added_out.extend(refused.clone());
            let removed_out: Vec<AzureWafWriteResult> = remove
                .iter()
                .map(|v| AzureWafWriteResult {
                    value: v.clone(),
                    is_done: true,
                    rule: None,
                    reason: None,
                })
                .collect();

            if !addable.is_empty() {
                self.is_waiting_for_priority = plan
                    .added
                    .iter()
                    .any(|a| a.refusal == Some(CloudWafSlotRefusal::NoFreePriority));
            }

            if !plan.is_changed && !needs_rewrite {
                self.record_write(analysis, &plan.slots, &deleted, &removing);
                return (added_out, removed_out);
            }

            let next_rules = self.build_rules(analysis, &plan.slots, &HashSet::new());
            match self.write_policy(&read, &next_rules).await {
                Ok(()) => {
                    self.record_write(analysis, &plan.slots, &deleted, &removing);
                    return (added_out, removed_out);
                }
                Err(err) if err.status == Some(412) => continue,
                Err(err) => return fail_all(self.explain_write_failure(&err)),
            }
        }

        fail_all(cloud_waf_reason(
            cloud_waf_reasons::KEPT_CHANGING,
            [
                ("policy", self.policy_name().to_string()),
                ("tries", AZURE_WAF_WRITE_ATTEMPTS.to_string()),
            ],
            std::iter::empty::<(&str, f64)>(),
        ))
    }

    /// Rewrites OneUptime's rules if the user changed `clientAddress` (`rewriteIfNeeded`).
    pub async fn rewrite_if_needed(&mut self) -> Result<bool, AzureWafError> {
        let read = self.read(false).await?;
        if !read
            .analysis
            .own
            .iter()
            .any(|r| r.state == AzureWafOwnRuleState::ToRewrite)
        {
            return Ok(false);
        }
        let (_added, removed) = self.change(&[], &[]).await;
        if let Some(reason) = removed
            .into_iter()
            .find_map(|r| (!r.is_done).then_some(r.reason).flatten())
        {
            return Err(AzureWafError::new(reason));
        }
        Ok(true)
    }

    /// Restores turned-off, changed, or deleted OneUptime rules (`putBack`).
    pub async fn put_back(&mut self) -> Result<AzureWafState, AzureWafError> {
        for attempt in 1..=AZURE_WAF_WRITE_ATTEMPTS {
            let read = self.read(attempt > 1).await?;
            let analysis = &read.analysis;
            let mut restore = HashSet::new();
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
            let mut slots: Vec<CloudWafValueSlot> = analysis
                .own
                .iter()
                .map(|rule| {
                    if matches!(
                        rule.state,
                        AzureWafOwnRuleState::TurnedOff | AzureWafOwnRuleState::Changed
                    ) {
                        restore.insert(rule.index);
                    }
                    let meant = recorded.get(&rule.index);
                    let values = if restore.contains(&rule.index) {
                        meant.cloned().unwrap_or_else(|| rule.values.clone())
                    } else if !rule.values.is_empty() {
                        rule.values.clone()
                    } else {
                        meant.cloned().unwrap_or_default()
                    };
                    CloudWafValueSlot {
                        index: rule.index,
                        priority: rule.priority,
                        values,
                        is_frozen: false,
                    }
                })
                .collect();

            let mut free = analysis.free_priorities.clone();
            let mut still_deleted = Vec::new();
            for del in &analysis.deleted {
                if del.values.is_empty() {
                    continue;
                }
                let picked = if let Some(pos) = free.iter().position(|&p| p == del.priority) {
                    Some(free.remove(pos))
                } else if !free.is_empty() {
                    Some(free.remove(0))
                } else {
                    None
                };
                let Some(priority) = picked else {
                    still_deleted.push(del.clone());
                    continue;
                };
                slots.push(CloudWafValueSlot {
                    index: del.index,
                    priority,
                    values: del.values.clone(),
                    is_frozen: false,
                });
            }

            let kept: Vec<CloudWafValueSlot> =
                slots.into_iter().filter(|s| !s.values.is_empty()).collect();

            if restore.is_empty() && still_deleted.len() == analysis.deleted.len() {
                self.is_waiting_for_priority = !still_deleted.is_empty();
                return self.read_state(false).await;
            }

            let next_rules = self.build_rules(analysis, &kept, &restore);
            match self.write_policy(&read, &next_rules).await {
                Ok(()) => {
                    self.record_write(analysis, &kept, &still_deleted, &HashSet::new());
                    self.is_waiting_for_priority = !still_deleted.is_empty();
                    return self.read_state(true).await;
                }
                Err(err) if err.status == Some(412) => continue,
                Err(err) => return Err(AzureWafError::new(self.explain_write_failure(&err))),
            }
        }

        Err(AzureWafError::new(cloud_waf_reason(
            cloud_waf_reasons::KEPT_CHANGING,
            [
                ("policy", self.policy_name().to_string()),
                ("tries", AZURE_WAF_WRITE_ATTEMPTS.to_string()),
            ],
            std::iter::empty::<(&str, f64)>(),
        )))
    }

    /// Removes every OneUptime rule from the policy, keeping customer rules intact (`removeAll`).
    pub async fn remove_all(&mut self) -> Result<bool, AzureWafError> {
        for attempt in 1..=AZURE_WAF_WRITE_ATTEMPTS {
            let read = self.read(attempt > 1).await?;
            if read.analysis.own.is_empty() {
                let mut d = self.details();
                d.rules.clear();
                d.drift.clear();
                self.record = Some(d);
                return Ok(false);
            }
            match self.write_policy(&read, &read.analysis.others).await {
                Ok(()) => {
                    let mut d = self.details();
                    d.rules.clear();
                    d.drift.clear();
                    self.record = Some(d);
                    return Ok(true);
                }
                Err(err) if err.status == Some(412) => continue,
                Err(err) => return Err(AzureWafError::new(self.explain_write_failure(&err))),
            }
        }
        Err(AzureWafError::new(cloud_waf_reason(
            cloud_waf_reasons::KEPT_CHANGING,
            [
                ("policy", self.policy_name().to_string()),
                ("tries", AZURE_WAF_WRITE_ATTEMPTS.to_string()),
            ],
            std::iter::empty::<(&str, f64)>(),
        )))
    }

    /// Checks whether the connection has read and write permissions on the policy (`checkAccess`).
    pub async fn check_access(&self) -> Result<Vec<PermissionCheck>, CloudError> {
        let path = format!(
            "{}/providers/Microsoft.Authorization/permissions?api-version={AZURE_PERMISSIONS_API_VERSION}",
            self.policy.id
        );
        let answer = self
            .clouds
            .azure_arm_request(
                &self.settings,
                Method::GET,
                &path,
                None,
                None,
                "permissions request",
            )
            .await?;

        let permissions: Vec<(Vec<String>, Vec<String>)> = answer
            .get("value")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .map(|entry| {
                        let list = |key: &str| -> Vec<String> {
                            entry
                                .get(key)
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_string)
                                        .collect()
                                })
                                .unwrap_or_default()
                        };
                        (list("actions"), list("notActions"))
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(self
            .kind()
            .required_actions()
            .into_iter()
            .map(|permission| {
                let is_granted = is_azure_action_permitted(&permission, &permissions);
                PermissionCheck {
                    permission,
                    is_granted,
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_domain_core::cloud_savings::aws::AwsKeys;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn no_room_reason_and_failure_explanations_cover_all_azure_waf_cases(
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
            "azure",
            Some(&json!({
                "tenantId": "11111111-1111-4111-8111-111111111111",
                "clientId": "22222222-2222-4222-8222-222222222222",
                "wafBlocklist": "rule"
            })),
            &ou_crypto::encrypt(r#"{"clientSecret":"sec"}"#, "test-secret"),
            "test-secret",
            None,
        )
        .map_err(|e| e.message)?;
        let policy = AzureWafPolicyRef {
            id: "/subscriptions/sub/resourceGroups/rg/providers/Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies/edge".to_string(),
            subscription_id: "sub".to_string(),
            resource_group: "rg".to_string(),
            name: "edge".to_string(),
            kind: AzureWafPolicyKind::ApplicationGateway,
        };
        let blocklist = AzureWafPolicyBlocklist::new(
            clouds,
            settings,
            policy,
            "Edge WAF".to_string(),
            "1a2b3c4d".to_string(),
            ClientAddress::SourceIp,
            None,
        );

        let mut analysis = analyze_azure_waf_policy(
            AzureWafPolicyKind::ApplicationGateway,
            &json!({}),
            "1a2b3c4d",
            "RemoteAddr",
            None,
        );
        assert_eq!(
            blocklist
                .no_room_reason(&analysis, CloudWafSlotRefusal::Full)
                .template,
            cloud_waf_reasons::FULL
        );
        analysis.pass_priority = None;
        assert_eq!(
            blocklist
                .no_room_reason(&analysis, CloudWafSlotRefusal::NoFreePriority)
                .template,
            cloud_waf_reasons::NO_FREE_PRIORITY_AT_ALL
        );
        analysis.pass_priority = Some(50);
        let no_free = blocklist.no_room_reason(&analysis, CloudWafSlotRefusal::NoFreePriority);
        assert_eq!(no_free.template, cloud_waf_reasons::NO_FREE_PRIORITY);
        assert_eq!(
            no_free.values.get("priority").map(String::as_str),
            Some("50")
        );

        assert_eq!(
            read_azure_error(&CloudError::from_status(
                "raw",
                400,
                r#"{"error":{"message":"  Policy locked  "}}"#.to_string()
            )),
            "Policy locked"
        );
        assert_eq!(
            read_azure_error(&CloudError::from_status("fallback", 500, "bad".to_string())),
            "fallback"
        );
        assert_eq!(
            read_azure_error(&CloudError::from_status("", 500, String::new())),
            "unknown error"
        );

        assert_eq!(
            blocklist
                .explain_read_failure(&CloudError::from_status("denied", 403, String::new()))
                .reason
                .template,
            cloud_waf_reasons::MAY_NOT_READ
        );
        assert_eq!(
            blocklist
                .explain_read_failure(&CloudError::from_status("missing", 404, String::new()))
                .reason
                .template,
            cloud_waf_reasons::POLICY_NOT_FOUND
        );
        assert_eq!(
            blocklist
                .explain_read_failure(&CloudError::from_status("boom", 500, String::new()))
                .reason
                .template,
            cloud_waf_reasons::COULD_NOT_READ
        );
        assert_eq!(
            blocklist
                .explain_write_failure(&CloudError::from_status("denied", 403, String::new()))
                .template,
            cloud_waf_reasons::MAY_NOT_WRITE
        );
        assert_eq!(
            blocklist
                .explain_write_failure(&CloudError::from_status("missing", 404, String::new()))
                .template,
            cloud_waf_reasons::POLICY_NOT_FOUND
        );
        Ok(())
    }
}
