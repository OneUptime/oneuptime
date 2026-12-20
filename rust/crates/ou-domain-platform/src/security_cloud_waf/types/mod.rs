//! Shared types, localized reasons, and pure planners for Cloud WAF blocklist enforcement
//! (`SecurityBlockReason.ts`, `CloudWafReasons.ts`, `SecurityBlockCloudWaf.ts`,
//! `CloudWafRuleSlots.ts`, `AwsWafBlocklist.ts`, `AzureWafBlocklist.ts`, `CloudArmorBlocklist.ts`).

mod aws;
mod azure;
mod cloud_armor;
#[cfg(test)]
mod tests;

pub use aws::*;
pub use azure::*;
pub use cloud_armor::*;

use crate::security_data_hooks::security_block_rules::read_value;
use ou_domain_core::cloud_savings::aws::external_id_for_project;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

// ---------- SecurityBlockReason ----------

/// Maximum stored length of a single reason value (`SECURITY_BLOCK_REASON_VALUE_MAX_LENGTH`).
pub const SECURITY_BLOCK_REASON_VALUE_MAX_LENGTH: usize = 1000;
pub(super) const MAX_PART_DEPTH: usize = 3;

/// Reconciler frames around destination / protection reasons (`SECURITY_BLOCK_REASON_FRAMES`).
pub mod reason_frames {
    /// Block not applied at a destination.
    pub const NOT_APPLIED: &str = "Not applied: {{reason}}";
    /// Block not removed at a destination.
    pub const NOT_REMOVED: &str = "Not removed: {{reason}}";
    /// Destination removed or disabled.
    pub const NO_LONGER_ENFORCES: &str = "{{destination}} no longer enforces the blocklist.";
    /// Destination read failed.
    pub const COULD_NOT_READ: &str = "Could not read {{destination}}: {{error}}";
    /// Destination read-back failed.
    pub const COULD_NOT_READ_BACK: &str = "Could not read {{destination}} back: {{error}}";
    /// Destination write failed.
    pub const COULD_NOT_WRITE: &str = "Could not write to {{destination}}: {{error}}";
    /// Destination setup failed.
    pub const NOT_READY: &str = "{{destination}} is not ready to hold blocks: {{error}}";
    /// Block held back because address is now protected (same value).
    pub const HELD_BACK: &str =
        "Held back: {{value}} is protected now, so OneUptime took the block off. {{protection}}";
    /// Block held back because address is now protected (overlapping range/domain).
    pub const HELD_BACK_OVERLAPPING: &str =
        "Held back: {{value}} is protected now, so OneUptime took the block off. {{overlap}} {{protection}}";
}

/// Cloud WAF reason templates (`CLOUD_WAF_REASONS`).
pub mod cloud_waf_reasons {
    /// Destination cannot challenge.
    pub const CANNOT_CHALLENGE: &str = "{{product}} cannot challenge: it can only block.";
    /// Application Gateway is IPv4-only.
    pub const IPV4_ONLY: &str =
        "Application Gateway matches IPv4 addresses only, so it cannot block {{value}}.";
    /// Non-address indicator.
    pub const NOT_AN_ADDRESS: &str = "{{product}} holds IPv4 and IPv6 addresses and ranges only.";
    /// Policy capacity reached.
    pub const FULL: &str = "{{policy}} is full: OneUptime's rules there hold {{addresses}} addresses, the most it keeps in one policy.";
    /// No free priority before first Allow rule.
    pub const NO_FREE_PRIORITY: &str = "{{policy}} has no free priority before your first Allow rule (priority {{priority}}) for another rule of OneUptime's, and OneUptime never renumbers your rules. Free a priority before it, and OneUptime adds its rule there.";
    /// No free priority at all.
    pub const NO_FREE_PRIORITY_AT_ALL: &str = "{{policy}} has no free priority for another rule of OneUptime's: every priority from {{lowest}} to {{highest}} is taken, and OneUptime never renumbers your rules. Free one, and OneUptime adds its rule there.";
    /// Azure rule turned off by hand.
    pub const RULE_TURNED_OFF: &str = "OneUptime's rule {{rule}} in {{policy}} was turned off by hand, so the blocks it holds are not enforced. Select Put It Back to turn it on again.";
    /// Azure rule changed by hand.
    pub const RULE_CHANGED: &str = "OneUptime's rule {{rule}} in {{policy}} was changed by hand, so the blocks it holds are not enforced. Select Put It Back to write it again.";
    /// Azure rule deleted by hand.
    pub const RULE_DELETED: &str = "OneUptime's rule {{rule}} in {{policy}} was deleted by hand, so the blocks it held are not enforced. Select Put It Back to add it again.";
    /// Cloud Armor rule set to preview by hand.
    pub const PRIORITY_RULE_TURNED_OFF: &str = "OneUptime's rule at priority {{priority}} in {{policy}} was set to preview by hand, so the blocks it holds are not enforced. Select Put It Back to enforce it again.";
    /// Cloud Armor rule changed by hand.
    pub const PRIORITY_RULE_CHANGED: &str = "OneUptime's rule at priority {{priority}} in {{policy}} was changed by hand, so the blocks it holds are not enforced. Select Put It Back to write it again.";
    /// Cloud Armor rule deleted by hand.
    pub const PRIORITY_RULE_DELETED: &str = "OneUptime's rule at priority {{priority}} in {{policy}} was deleted by hand, so the blocks it held are not enforced. Select Put It Back to add it again.";
    /// Cloud Armor address group deleted by hand.
    pub const GROUP_DELETED: &str = "OneUptime's address group {{group}} was deleted by hand, so its blocks are not enforced. Select Put It Back to make it again.";
    /// Cloud Armor address group full.
    pub const GROUP_FULL: &str = "OneUptime's address group {{group}} is full: it holds {{capacity}} ranges, the capacity it was made with.";
    /// Azure policy turned off.
    pub const POLICY_TURNED_OFF: &str = "{{policy}} is turned off in Azure, so it blocks nothing. Turn it on, and its blocks are enforced from the next check.";
    /// Azure policy in Detection mode.
    pub const POLICY_IN_DETECTION: &str = "{{policy}} is in Detection mode, so Azure WAF only logs the requests OneUptime's rules match. Switch it to Prevention mode, and its blocks are enforced from the next check.";
    /// Azure Application Gateway policy not attached.
    pub const GATEWAY_POLICY_NOT_ATTACHED: &str = "{{policy}} is not associated with an application gateway, a listener or a path rule, so it blocks nothing. Associate it in Azure, and its blocks are enforced from the next check.";
    /// Azure Front Door policy not attached.
    pub const FRONT_DOOR_POLICY_NOT_ATTACHED: &str = "{{policy}} is not associated with a Front Door domain, so it blocks nothing. Associate it in Azure, and its blocks are enforced from the next check.";
    /// Azure provisioning failed.
    pub const PROVISIONING_FAILED: &str = "Azure could not apply the last change to {{policy}}: its provisioning state is Failed. Check the policy in the Azure portal. OneUptime reads it again on each check.";
    /// Azure applying change.
    pub const APPLYING: &str = "Azure is applying the last change to {{policy}}. Its new blocks are enforced once it is done, usually within a few minutes.";
    /// Policy kept changing (ETag 412).
    pub const KEPT_CHANGING: &str = "{{policy}} kept changing while OneUptime wrote it ({{tries}} tries). OneUptime tries again shortly.";
    /// Azure busy (409).
    pub const BUSY: &str =
        "Azure is still applying an earlier change to {{policy}}. OneUptime writes it again shortly.";
    /// Missing write permission.
    pub const MAY_NOT_WRITE: &str = "OneUptime may not write {{policy}}: the connection has no {{permission}} there. Grant it with the lines the Add WAF dialog shows for the policy, then select Check Again.";
    /// Missing read permission.
    pub const MAY_NOT_READ: &str = "OneUptime may not read {{policy}}: the connection has no {{permission}} there. Grant it with the lines the Add WAF dialog shows for the policy, then select Check Again.";
    /// Policy not found (404).
    pub const POLICY_NOT_FOUND: &str =
        "{{policy}} was not found: it may have been deleted. Remove it here if it no longer exists.";
    /// Generic cloud refusal.
    pub const REFUSED: &str = "{{cloud}} refused the change to {{policy}}: {{error}}";
    /// Generic read failure.
    pub const COULD_NOT_READ: &str = "OneUptime could not read {{policy}}: {{error}}";
    /// Cloud Armor quota used up.
    pub const QUOTA_USED_UP: &str = "Google Cloud refused another rule in {{policy}} as over a quota: {{error}} Ask Google Cloud for more, or delete rules you no longer use.";
    /// Cloud Armor rules mode full.
    pub const RULES_FULL: &str = "{{policy}} is full: OneUptime's rules there hold {{addresses}} addresses, 10 to a rule. A global backend policy of a project with Cloud Armor Enterprise holds far more, in address groups.";
    /// Cloud Armor network edge policy unsupported.
    pub const NETWORK_POLICY: &str = "{{policy}} is a network edge security policy, whose rules match packets rather than requests, so OneUptime does not keep the blocklist in it. Pick a backend or edge security policy.";
}

/// Structured localized reason (`SecurityBlockReason`).
#[derive(Debug, Clone, PartialEq)]
pub struct SecurityBlockReason {
    /// English template key.
    pub template: String,
    /// Verbatim placeholder values.
    pub values: BTreeMap<String, String>,
    /// Numeric placeholder values (formatted with en-US commas in English).
    pub numbers: BTreeMap<String, f64>,
    /// Nested localized sentence parts.
    pub parts: BTreeMap<String, SecurityBlockReason>,
}

impl SecurityBlockReason {
    /// Creates a reason with no placeholders.
    pub fn plain(template: impl Into<String>) -> Self {
        Self {
            template: template.into(),
            values: BTreeMap::new(),
            numbers: BTreeMap::new(),
            parts: BTreeMap::new(),
        }
    }

    /// Creates a reason with string values.
    pub fn with_values(
        template: impl Into<String>,
        values: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        Self {
            template: template.into(),
            values: values
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            numbers: BTreeMap::new(),
            parts: BTreeMap::new(),
        }
    }

    /// Attaches numeric placeholders.
    #[must_use]
    pub fn with_numbers(
        mut self,
        numbers: impl IntoIterator<Item = (impl Into<String>, f64)>,
    ) -> Self {
        for (k, v) in numbers {
            self.numbers.insert(k.into(), v);
        }
        self
    }

    /// Attaches nested sentence parts.
    #[must_use]
    pub fn with_parts(
        mut self,
        parts: impl IntoIterator<Item = (impl Into<String>, SecurityBlockReason)>,
    ) -> Self {
        for (k, v) in parts {
            self.parts.insert(k.into(), v);
        }
        self
    }

    /// Wraps a destination reason inside a reconciler frame (`frameSecurityBlockReason`).
    pub fn frame(frame_template: &str, sentence: Option<Self>) -> Option<Self> {
        sentence.map(|part| Self::plain(frame_template).with_parts([("reason", part)]))
    }

    /// Wraps a failure reason with the destination name (`frameSecurityBlockFailure`).
    pub fn frame_failure(
        frame_template: &str,
        destination: &str,
        error: Option<Self>,
    ) -> Option<Self> {
        error.map(|part| {
            Self::with_values(frame_template, [("destination", destination)])
                .with_parts([("error", part)])
        })
    }

    /// Whether this reason is a held-back protection reason (`isSecurityBlockHeldBackReason`).
    pub fn is_held_back(&self) -> bool {
        self.template == reason_frames::HELD_BACK
            || self.template == reason_frames::HELD_BACK_OVERLAPPING
    }

    /// Renders the reason in English (`fillSecurityBlockReason`).
    pub fn fill_english(&self) -> String {
        let mut out = self.template.clone();
        for (k, v) in &self.values {
            out = out.replace(&format!("{{{{{k}}}}}"), v);
        }
        for (k, n) in &self.numbers {
            out = out.replace(&format!("{{{{{k}}}}}"), &format_en_number(*n));
        }
        for (k, part) in &self.parts {
            out = out.replace(&format!("{{{{{k}}}}}"), &part.fill_english());
        }
        out
    }

    /// Serializes to the JSON column shape (`toSecurityBlockReasonJson`).
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("template".to_string(), json!(self.template));
        if !self.values.is_empty() {
            let values: Map<String, Value> = self
                .values
                .iter()
                .map(|(k, v)| (k.clone(), json!(v)))
                .collect();
            obj.insert("values".to_string(), Value::Object(values));
        }
        if !self.numbers.is_empty() {
            let numbers: Map<String, Value> = self
                .numbers
                .iter()
                .map(|(k, v)| {
                    let val = if v.fract() == 0.0 && v.abs() < 1e15 {
                        json!(*v as i64)
                    } else {
                        json!(v)
                    };
                    (k.clone(), val)
                })
                .collect();
            obj.insert("numbers".to_string(), Value::Object(numbers));
        }
        if !self.parts.is_empty() {
            let parts: Map<String, Value> = self
                .parts
                .iter()
                .map(|(k, v)| (k.clone(), v.to_json()))
                .collect();
            obj.insert("parts".to_string(), Value::Object(parts));
        }
        Value::Object(obj)
    }

    /// Reads a stored JSON reason (`readSecurityBlockReason`).
    pub fn from_json(value: &Value) -> Option<Self> {
        Self::from_json_depth(value, 0)
    }

    pub(super) fn from_json_depth(value: &Value, depth: usize) -> Option<Self> {
        if depth > MAX_PART_DEPTH {
            return None;
        }
        let obj = value.as_object()?;
        let template = obj.get("template")?.as_str()?;
        if template.trim().is_empty() {
            return None;
        }
        let mut values = BTreeMap::new();
        if let Some(map) = obj.get("values").and_then(Value::as_object) {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    let trimmed: String = s
                        .chars()
                        .take(SECURITY_BLOCK_REASON_VALUE_MAX_LENGTH)
                        .collect();
                    values.insert(k.clone(), trimmed);
                }
            }
        }
        let mut numbers = BTreeMap::new();
        if let Some(map) = obj.get("numbers").and_then(Value::as_object) {
            for (k, v) in map {
                if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
                    numbers.insert(k.clone(), n);
                }
            }
        }
        let mut parts = BTreeMap::new();
        if let Some(map) = obj.get("parts").and_then(Value::as_object) {
            for (k, v) in map {
                if let Some(part) = Self::from_json_depth(v, depth + 1) {
                    parts.insert(k.clone(), part);
                }
            }
        }
        Some(Self {
            template: template.to_string(),
            values,
            numbers,
            parts,
        })
    }
}

/// Formats a finite number with en-US grouping commas (matching `Intl.NumberFormat("en-US")`).
pub fn format_en_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        let negative = value < 0.0;
        let digits = (value.abs() as u64).to_string();
        let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
        if negative {
            out.push('-');
        }
        for (idx, ch) in digits.chars().enumerate() {
            if idx > 0 && (digits.len() - idx).is_multiple_of(3) {
                out.push(',');
            }
            out.push(ch);
        }
        out
    } else {
        format!("{value}")
    }
}

/// Helper matching `cloudWafReason(template, values, numbers)`.
pub fn cloud_waf_reason(
    template: &str,
    values: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    numbers: impl IntoIterator<Item = (impl Into<String>, f64)>,
) -> SecurityBlockReason {
    SecurityBlockReason::with_values(template, values).with_numbers(numbers)
}

// ---------- Cloud WAF status / client address / left-in-cloud ----------

/// Maximum stored length of `SecurityBlockCloudWaf.statusMessage`.
pub const CLOUD_WAF_MESSAGE_MAX_LENGTH: usize = 1000;

/// Status of a `SecurityBlockCloudWaf` row (`SecurityBlockCloudWafStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudWafStatus {
    /// Added and not read yet.
    Checking,
    /// Enforcing the blocklist.
    Enforcing,
    /// Waiting for customer IaC rule referencing OneUptime's IP sets.
    WaitingForRule,
    /// No free priority for OneUptime's rule(s).
    NoFreePriority,
    /// Cloud is still provisioning the latest policy change.
    Applying,
    /// OneUptime's rule or address group was changed/turned off/deleted by hand.
    Drifted,
    /// Could not read/write or policy itself blocks nothing.
    Failed,
}

impl CloudWafStatus {
    /// Stored enum string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Checking => "Checking",
            Self::Enforcing => "Enforcing",
            Self::WaitingForRule => "WaitingForRule",
            Self::NoFreePriority => "NoFreePriority",
            Self::Applying => "Applying",
            Self::Drifted => "Drifted",
            Self::Failed => "Failed",
        }
    }
}

/// Where a cloud WAF reads the client's address (`SecurityBlockClientAddress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientAddress {
    /// Direct socket / connecting IP.
    SourceIp,
    /// Last entry in `X-Forwarded-For`.
    XForwardedFor,
    /// `CF-Connecting-IP`.
    CfConnectingIp,
    /// `True-Client-IP`.
    TrueClientIp,
    /// Azure Front Door `RemoteAddr`.
    ForwardedClient,
    /// Cloud Armor `origin.user_ip`.
    UserIp,
}

impl ClientAddress {
    /// Parses a stored `clientAddress` value, defaulting to `SourceIp`.
    pub fn parse_or_default(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("XForwardedFor") => Self::XForwardedFor,
            Some("CfConnectingIp") => Self::CfConnectingIp,
            Some("TrueClientIp") => Self::TrueClientIp,
            Some("ForwardedClient") => Self::ForwardedClient,
            Some("UserIp") => Self::UserIp,
            _ => Self::SourceIp,
        }
    }

    /// Stored enum string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SourceIp => "SourceIp",
            Self::XForwardedFor => "XForwardedFor",
            Self::CfConnectingIp => "CfConnectingIp",
            Self::TrueClientIp => "TrueClientIp",
            Self::ForwardedClient => "ForwardedClient",
            Self::UserIp => "UserIp",
        }
    }

    /// Header config for AWS WAF forwarded IP rules (`getSecurityBlockClientAddressHeader`).
    pub const fn aws_header(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::XForwardedFor => Some(("X-Forwarded-For", "LAST")),
            Self::CfConnectingIp => Some(("CF-Connecting-IP", "FIRST")),
            Self::TrueClientIp => Some(("True-Client-IP", "FIRST")),
            Self::SourceIp | Self::ForwardedClient | Self::UserIp => None,
        }
    }
}

/// Extracts the canonical client address from an AWS WAF sampled request
/// (`getAwsWafSampleClientAddress`).
pub fn get_aws_waf_sample_client_address(
    client_ip: &str,
    headers: &HashMap<String, Vec<String>>,
    client_address: ClientAddress,
) -> Option<String> {
    let Some((header_name, position)) = client_address.aws_header() else {
        return from_aws_waf_address(client_ip);
    };
    let values = headers.get(&header_name.to_lowercase())?;
    let addresses: Vec<&str> = values
        .iter()
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let picked = if position == "LAST" {
        addresses.last()
    } else {
        addresses.first()
    };
    picked.and_then(|addr| from_aws_waf_address(addr))
}

/// Kind of cloud resource left behind on WAF removal (`SecurityBlockCloudWafLeftKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudWafLeftKind {
    /// AWS WAF IP set.
    IpSet,
    /// Named rule (AWS WAF or Azure WAF).
    Rule,
    /// Cloud Armor priority-identified rule.
    PriorityRule,
    /// Cloud Armor address group.
    AddressGroup,
}

impl CloudWafLeftKind {
    /// Wire enum string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IpSet => "ipSet",
            Self::Rule => "rule",
            Self::PriorityRule => "priorityRule",
            Self::AddressGroup => "addressGroup",
        }
    }
}

/// One cloud item left behind when removing a cloud WAF (`SecurityBlockCloudWafLeftItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudWafLeftItem {
    /// Kind of leftover item.
    pub kind: CloudWafLeftKind,
    /// Resource name.
    pub name: String,
    /// Web ACL / policy name (for rules).
    pub web_acl: Option<String>,
    /// Priority (for Cloud Armor rules).
    pub priority: Option<i64>,
}

impl CloudWafLeftItem {
    /// Serializes to wire JSON matching `SecurityBlockCloudWafAPI.ts`.
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("kind".to_string(), json!(self.kind.as_str()));
        obj.insert("name".to_string(), json!(self.name));
        if let Some(web_acl) = &self.web_acl {
            if !web_acl.is_empty() {
                obj.insert("webAcl".to_string(), json!(web_acl));
            }
        }
        if let Some(priority) = self.priority {
            obj.insert("priority".to_string(), json!(priority));
        }
        Value::Object(obj)
    }
}

// ---------- CloudWafRuleSlots ----------

/// First 8 hex digits of a project's AWS external ID (`getCloudWafProjectSuffix`).
pub fn project_suffix(project_id: &str) -> String {
    let ext = external_id_for_project(project_id);
    ext.strip_prefix("oneuptime-")
        .unwrap_or(&ext)
        .chars()
        .take(8)
        .collect()
}

/// Canonical address key matching `getCloudWafValueKey`: `"35.205.11.131/32"` -> `"35.205.11.131"`.
pub fn value_key(value: &str) -> String {
    read_value(value).map_or_else(|| value.trim().to_lowercase(), |read| read.value)
}

/// One rule slot in an Azure WAF or Cloud Armor policy (`CloudWafValueSlot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudWafValueSlot {
    /// Slot index (`OneUptime<project>Block<index>` or `#<index>`).
    pub index: i64,
    /// Rule priority in the cloud policy.
    pub priority: i64,
    /// Canonical addresses/CIDRs held in this slot.
    pub values: Vec<String>,
    /// Turned off or changed by hand: takes nothing new until put back.
    pub is_frozen: bool,
}

/// Why an address could not be placed in a rule slot (`CloudWafSlotRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudWafSlotRefusal {
    /// Every slot OneUptime may take is full.
    Full,
    /// A new slot is needed and no priority is free before the customer's first Allow rule.
    NoFreePriority,
}

/// Outcome for one address passed to `plan_slots` (`CloudWafSlotAddition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudWafSlotAddition {
    /// Input address value.
    pub value: String,
    /// Whether the address is held in a slot.
    pub is_done: bool,
    /// Holding slot index when `is_done`.
    pub slot_index: Option<i64>,
    /// Refusal reason when `!is_done`.
    pub refusal: Option<CloudWafSlotRefusal>,
}

/// Result of planning slot mutations (`CloudWafSlotPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudWafSlotPlan {
    /// Resulting non-empty slots.
    pub slots: Vec<CloudWafValueSlot>,
    /// Existing slots whose values changed (and remain non-empty).
    pub changed: Vec<CloudWafValueSlot>,
    /// Newly created non-empty slots.
    pub created: Vec<CloudWafValueSlot>,
    /// Existing slots that became empty and should be deleted.
    pub emptied: Vec<CloudWafValueSlot>,
    /// Outcome per requested addition in input order.
    pub added: Vec<CloudWafSlotAddition>,
    /// Whether anything differs from the input slots.
    pub is_changed: bool,
}

/// Computes the lowest free priorities in `[lowest, highest]` strictly below `pass_priority`
/// (`getCloudWafFreePriorities`).
pub fn free_priorities(
    used_priorities: &[i64],
    pass_priority: Option<i64>,
    lowest: i64,
    highest: i64,
    limit: usize,
) -> Vec<i64> {
    let used: HashSet<i64> = used_priorities.iter().copied().collect();
    let last = match pass_priority {
        None => highest,
        Some(pass) => highest.min(pass.saturating_sub(1)),
    };
    let mut free = Vec::new();
    let mut p = lowest;
    while p <= last && free.len() < limit {
        if !used.contains(&p) {
            free.push(p);
        }
        if p == i64::MAX {
            break;
        }
        p += 1;
    }
    free
}

/// Pure slot planner matching `planCloudWafValueSlots`.
pub fn plan_slots(
    initial_slots: &[CloudWafValueSlot],
    add: &[String],
    remove: &[String],
    per_slot: usize,
    max_slots: usize,
    free_prios: &[i64],
    min_next_index: Option<i64>,
) -> CloudWafSlotPlan {
    let removing: HashSet<String> = remove.iter().map(|v| value_key(v)).collect();
    let mut working: Vec<CloudWafValueSlot> = initial_slots
        .iter()
        .map(|slot| CloudWafValueSlot {
            index: slot.index,
            priority: slot.priority,
            values: slot
                .values
                .iter()
                .filter(|v| !removing.contains(&value_key(v)))
                .cloned()
                .collect(),
            is_frozen: slot.is_frozen,
        })
        .collect();
    working.sort_by_key(|s| s.index);

    let mut held: HashMap<String, i64> = HashMap::new();
    for slot in &working {
        for v in &slot.values {
            held.insert(value_key(v), slot.index);
        }
    }

    let mut created_indices: HashSet<i64> = HashSet::new();
    let mut free: std::collections::VecDeque<i64> = free_prios.iter().copied().collect();
    let mut next_index = min_next_index.unwrap_or(1).max(1);
    for slot in &working {
        next_index = next_index.max(slot.index + 1);
    }

    let mut added = Vec::with_capacity(add.len());
    for value in add {
        let key = value_key(value);
        if let Some(&holder) = held.get(&key) {
            added.push(CloudWafSlotAddition {
                value: value.clone(),
                is_done: true,
                slot_index: Some(holder),
                refusal: None,
            });
            continue;
        }

        let target_pos = working
            .iter()
            .position(|candidate| !candidate.is_frozen && candidate.values.len() < per_slot);

        let slot_pos = match target_pos {
            Some(pos) => pos,
            None => {
                let counted = working
                    .iter()
                    .filter(|c| !c.values.is_empty() || !c.is_frozen)
                    .count();
                if counted >= max_slots {
                    added.push(CloudWafSlotAddition {
                        value: value.clone(),
                        is_done: false,
                        slot_index: None,
                        refusal: Some(CloudWafSlotRefusal::Full),
                    });
                    continue;
                }
                let Some(priority) = free.pop_front() else {
                    added.push(CloudWafSlotAddition {
                        value: value.clone(),
                        is_done: false,
                        slot_index: None,
                        refusal: Some(CloudWafSlotRefusal::NoFreePriority),
                    });
                    continue;
                };
                let idx = next_index;
                next_index += 1;
                working.push(CloudWafValueSlot {
                    index: idx,
                    priority,
                    values: Vec::new(),
                    is_frozen: false,
                });
                created_indices.insert(idx);
                working.len() - 1
            }
        };

        let slot_idx = working[slot_pos].index;
        working[slot_pos].values.push(value.clone());
        held.insert(key, slot_idx);
        added.push(CloudWafSlotAddition {
            value: value.clone(),
            is_done: true,
            slot_index: Some(slot_idx),
            refusal: None,
        });
    }

    let before: HashMap<i64, &CloudWafValueSlot> =
        initial_slots.iter().map(|s| (s.index, s)).collect();
    let same_values = |a: &[String], b: &[String]| -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b.iter())
                .all(|(x, y)| value_key(x) == value_key(y))
    };

    let mut slots = Vec::new();
    let mut changed = Vec::new();
    let mut created = Vec::new();
    let mut emptied = Vec::new();

    for slot in working {
        let was = before.get(&slot.index).copied();
        if slot.values.is_empty() {
            if let Some(was) = was {
                emptied.push(was.clone());
            }
            continue;
        }
        if created_indices.contains(&slot.index) {
            created.push(slot.clone());
        } else if let Some(was) = was {
            if !same_values(&was.values, &slot.values) {
                changed.push(slot.clone());
            }
        }
        slots.push(slot);
    }

    let is_changed = !changed.is_empty() || !emptied.is_empty() || !created.is_empty();
    CloudWafSlotPlan {
        slots,
        changed,
        created,
        emptied,
        added,
        is_changed,
    }
}
