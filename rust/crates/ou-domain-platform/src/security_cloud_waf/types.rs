//! Shared types, localized reasons, and pure planners for Cloud WAF blocklist enforcement
//! (`SecurityBlockReason.ts`, `CloudWafReasons.ts`, `SecurityBlockCloudWaf.ts`,
//! `CloudWafRuleSlots.ts`, `AwsWafBlocklist.ts`, `AzureWafBlocklist.ts`, `CloudArmorBlocklist.ts`).

use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block_rules::{read_value, Action};
use ou_domain_core::cloud_savings::aws::external_id_for_project;
use ou_security::log_parsers::js::js_trim;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

// ---------- SecurityBlockReason ----------

/// Maximum stored length of a single reason value (`SECURITY_BLOCK_REASON_VALUE_MAX_LENGTH`).
pub const SECURITY_BLOCK_REASON_VALUE_MAX_LENGTH: usize = 1000;
const MAX_PART_DEPTH: usize = 3;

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

    fn from_json_depth(value: &Value, depth: usize) -> Option<Self> {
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

// ---------- AWS WAF types & planners ----------

/// AWS WAF IP set maximum entries (`AWS_WAF_IP_SET_MAX_ADDRESSES`).
pub const AWS_WAF_IP_SET_MAX_ADDRESSES: usize = 10_000;
/// AWS WAF IP set description (`AWS_WAF_BLOCKLIST_SET_DESCRIPTION`).
pub const AWS_WAF_BLOCKLIST_SET_DESCRIPTION: &str =
    "Kept by OneUptime from your project's blocklist. Changes made here are replaced.";

/// AWS WAF scope (`AwsWafScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AwsWafScope {
    /// Regional web ACL / IP sets.
    Regional,
    /// CloudFront global web ACL / IP sets (in `us-east-1`).
    CloudFront,
}

impl AwsWafScope {
    /// AWS API string (`REGIONAL` or `CLOUDFRONT`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regional => "REGIONAL",
            Self::CloudFront => "CLOUDFRONT",
        }
    }
}

/// Parsed AWS WAFv2 ARN (`AwsWafArn`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsWafArn {
    /// Full ARN.
    pub arn: String,
    /// Partition (`aws`, `aws-us-gov`, `aws-cn`).
    pub partition: String,
    /// AWS region.
    pub region: String,
    /// 12-digit AWS account ID.
    pub account_id: String,
    /// Regional or CloudFront.
    pub scope: AwsWafScope,
    /// Resource type (`webacl`, `ipset`).
    pub resource_type: String,
    /// Resource name.
    pub name: String,
    /// Resource UUID.
    pub id: String,
}

fn is_aws_region_text(region: &str) -> bool {
    let parts: Vec<&str> = region.split('-').collect();
    let lower = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase());
    match parts.as_slice() {
        [first, middle @ .., last] if !middle.is_empty() => {
            first.len() == 2
                && lower(first)
                && middle.iter().all(lower)
                && (1..=2).contains(&last.len())
                && last.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

fn is_lower_uuid(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, len)| {
            part.len() == len
                && part
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// Parses an AWS WAFv2 ARN (`parseAwsWafArn`).
pub fn parse_aws_waf_arn(value: &str) -> Option<AwsWafArn> {
    if value.len() > 2048 {
        return None;
    }
    let arn = js_trim(value);
    let parts: Vec<&str> = arn.split(':').collect();
    let [arn_lit, partition, service, region, account_id, resource] = parts.as_slice() else {
        return None;
    };
    let path: Vec<&str> = resource.split('/').collect();
    let [scope_word, resource_type, name, id] = path.as_slice() else {
        return None;
    };
    let scope = match *scope_word {
        "regional" => AwsWafScope::Regional,
        "global" => AwsWafScope::CloudFront,
        _ => return None,
    };
    let valid = *arn_lit == "arn"
        && *service == "wafv2"
        && partition.starts_with("aws")
        && is_aws_region_text(region)
        && account_id.len() == 12
        && account_id.bytes().all(|b| b.is_ascii_digit())
        && !resource_type.is_empty()
        && (1..=128).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && is_lower_uuid(id);
    valid.then(|| AwsWafArn {
        arn: arn.to_string(),
        partition: (*partition).to_string(),
        region: (*region).to_string(),
        account_id: (*account_id).to_string(),
        scope,
        resource_type: (*resource_type).to_string(),
        name: (*name).to_string(),
        id: (*id).to_string(),
    })
}

/// One of the project's four AWS WAF IP sets (`AwsWafBlocklistSetSpec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsWafBlocklistSetSpec {
    /// `"block-ipv4"`, `"block-ipv6"`, `"challenge-ipv4"`, `"challenge-ipv6"`.
    pub key: &'static str,
    /// Full IP set name (`oneuptime-<suffix>-<key>`).
    pub name: String,
    /// Block or Challenge.
    pub action: Action,
    /// IPv4 or IPv6.
    pub family: AddressFamily,
    /// `"IPV4"` or `"IPV6"`.
    pub ip_address_version: &'static str,
}

/// The project's four AWS WAF IP sets (`getAwsWafBlocklistSets`).
pub fn aws_waf_blocklist_sets(project_id: &str) -> Vec<AwsWafBlocklistSetSpec> {
    let suffix = project_suffix(project_id);
    [
        ("block-ipv4", Action::Block, AddressFamily::V4, "IPV4"),
        ("block-ipv6", Action::Block, AddressFamily::V6, "IPV6"),
        (
            "challenge-ipv4",
            Action::Challenge,
            AddressFamily::V4,
            "IPV4",
        ),
        (
            "challenge-ipv6",
            Action::Challenge,
            AddressFamily::V6,
            "IPV6",
        ),
    ]
    .into_iter()
    .map(|(key, action, family, version)| AwsWafBlocklistSetSpec {
        key,
        name: format!("oneuptime-{suffix}-{key}"),
        action,
        family,
        ip_address_version: version,
    })
    .collect()
}

/// The project's two AWS WAF rule names (`getAwsWafBlocklistRuleNames`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsWafRuleNames {
    /// Block rule name (`OneUptime-Blocklist-<suffix>`).
    pub block: String,
    /// Challenge rule name (`OneUptime-Challenge-<suffix>`).
    pub challenge: String,
}

impl AwsWafRuleNames {
    /// Builds rule names for `project_id`.
    pub fn for_project(project_id: &str) -> Self {
        let suffix = project_suffix(project_id);
        Self {
            block: format!("OneUptime-Blocklist-{suffix}"),
            challenge: format!("OneUptime-Challenge-{suffix}"),
        }
    }

    /// Rule name for `action`.
    pub fn for_action(&self, action: Action) -> &str {
        if action == Action::Challenge {
            &self.challenge
        } else {
            &self.block
        }
    }
}

/// Formats a block value as an AWS WAF IP set CIDR (`toAwsWafAddress`).
pub fn to_aws_waf_address(value: &str) -> Option<String> {
    let read = read_value(value)?;
    let block = read.block?;
    if block.prefix_length == 0 {
        return None;
    }
    let full = match block.family {
        AddressFamily::V4 => 32,
        AddressFamily::V6 => 128,
    };
    Some(if block.prefix_length == full {
        format!("{}/{full}", read.value)
    } else {
        read.value
    })
}

/// Canonical block value from an AWS WAF IP set entry (`fromAwsWafAddress`).
pub fn from_aws_waf_address(address: &str) -> Option<String> {
    read_value(address).map(|r| r.value)
}

/// IP family of a block value (`getAwsWafAddressFamily`).
pub fn aws_waf_address_family(value: &str) -> Option<AddressFamily> {
    read_value(value)?.block.map(|b| b.family)
}

/// Builds an AWS WAF IPSetReferenceStatement (`buildAwsWafIpSetReference`).
pub fn build_aws_waf_ip_set_reference(arn: &str, client_address: ClientAddress) -> Value {
    let mut inner = Map::new();
    inner.insert("ARN".to_string(), json!(arn));
    if let Some((header, position)) = client_address.aws_header() {
        inner.insert(
            "IPSetForwardedIPConfig".to_string(),
            json!({
                "HeaderName": header,
                "FallbackBehavior": "NO_MATCH",
                "Position": position,
            }),
        );
    }
    json!({ "IPSetReferenceStatement": inner })
}

/// Builds one of OneUptime's AWS WAF web ACL rules (`buildAwsWafBlocklistRule`).
pub fn build_aws_waf_rule(
    name: &str,
    action: Action,
    priority: i64,
    ipv4_set_arn: &str,
    ipv6_set_arn: &str,
    client_address: ClientAddress,
) -> Value {
    json!({
        "Name": name,
        "Priority": priority,
        "Action": if action == Action::Challenge { json!({ "Challenge": {} }) } else { json!({ "Block": {} }) },
        "Statement": {
            "OrStatement": {
                "Statements": [
                    build_aws_waf_ip_set_reference(ipv4_set_arn, client_address),
                    build_aws_waf_ip_set_reference(ipv6_set_arn, client_address),
                ]
            }
        },
        "VisibilityConfig": {
            "SampledRequestsEnabled": true,
            "CloudWatchMetricsEnabled": true,
            "MetricName": name,
        }
    })
}

fn aws_rule_action(rule: &Value) -> Option<Action> {
    let action = rule.get("Action")?.as_object()?;
    if action.contains_key("Block") {
        Some(Action::Block)
    } else if action.contains_key("Challenge") {
        Some(Action::Challenge)
    } else {
        None
    }
}

fn aws_rule_ip_set_refs(rule: &Value) -> Vec<&Map<String, Value>> {
    let Some(statement) = rule.get("Statement").and_then(Value::as_object) else {
        return Vec::new();
    };
    if let Some(direct) = statement
        .get("IPSetReferenceStatement")
        .and_then(Value::as_object)
    {
        if direct
            .get("ARN")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return vec![direct];
        }
    }
    let Some(statements) = statement
        .get("OrStatement")
        .and_then(|o| o.get("Statements"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    statements
        .iter()
        .filter_map(|item| {
            item.get("IPSetReferenceStatement")
                .and_then(Value::as_object)
                .filter(|r| {
                    r.get("ARN")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                })
        })
        .collect()
}

fn aws_ref_reads_client_address(
    reference: &Map<String, Value>,
    client_address: ClientAddress,
) -> bool {
    let header = client_address.aws_header();
    let config = reference
        .get("IPSetForwardedIPConfig")
        .and_then(Value::as_object);
    let header_name = config
        .and_then(|c| c.get("HeaderName"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let configured = !header_name.is_empty();
    let Some((expected_header, expected_pos)) = header else {
        return !configured;
    };
    if !configured || !header_name.eq_ignore_ascii_case(expected_header) {
        return false;
    }
    let pos = config
        .and_then(|c| c.get("Position"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    if expected_pos == "LAST" {
        matches!(pos.as_str(), "LAST" | "ANY")
    } else {
        matches!(pos.as_str(), "FIRST" | "LAST" | "ANY")
    }
}

/// Set reference input for `find_aws_waf_enforcement`.
#[derive(Debug, Clone)]
pub struct AwsWafSetRef {
    /// Set key (`"block-ipv4"`, etc.).
    pub key: &'static str,
    /// IP set ARN.
    pub arn: String,
    /// Action (`Block` or `Challenge`).
    pub action: Action,
}

/// Enforcement summary of a web ACL's rules (`AwsWafBlocklistEnforcement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsWafEnforcement {
    /// Set keys enforced by matching rules in the web ACL.
    pub enforced_set_keys: Vec<String>,
    /// CloudWatch metric name for sampled requests per action.
    pub sampled_metric_names: HashMap<String, String>,
}

/// Inspects a web ACL's rules to determine which OneUptime IP sets are enforced
/// (`findAwsWafBlocklistEnforcement`).
pub fn find_aws_waf_enforcement(
    rules: &[Value],
    sets: &[AwsWafSetRef],
    client_address: ClientAddress,
) -> AwsWafEnforcement {
    let mut enforced: HashSet<&'static str> = HashSet::new();
    let mut sampled_metric_names: HashMap<String, String> = HashMap::new();

    for rule in rules {
        let Some(action) = aws_rule_action(rule) else {
            continue;
        };
        let refs: Vec<&Map<String, Value>> = aws_rule_ip_set_refs(rule)
            .into_iter()
            .filter(|r| aws_ref_reads_client_address(r, client_address))
            .collect();
        let mut enforces_one = false;
        for set in sets {
            if set.action == action
                && refs
                    .iter()
                    .any(|r| r.get("ARN").and_then(Value::as_str) == Some(set.arn.as_str()))
            {
                enforced.insert(set.key);
                enforces_one = true;
            }
        }
        let visibility = rule.get("VisibilityConfig").and_then(Value::as_object);
        let metric_name = visibility
            .and_then(|v| v.get("MetricName"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let sampled = visibility
            .and_then(|v| v.get("SampledRequestsEnabled"))
            .and_then(Value::as_bool)
            == Some(true);
        if enforces_one && !metric_name.is_empty() && sampled {
            sampled_metric_names
                .entry(action.as_str().to_string())
                .or_insert_with(|| metric_name.to_string());
        }
    }

    let enforced_set_keys = sets
        .iter()
        .filter(|s| enforced.contains(s.key))
        .map(|s| s.key.to_string())
        .collect();
    AwsWafEnforcement {
        enforced_set_keys,
        sampled_metric_names,
    }
}

fn is_aws_waf_rule_current(rule: &Value, wanted: &Value) -> bool {
    if rule.get("Name").and_then(Value::as_str) != wanted.get("Name").and_then(Value::as_str) {
        return false;
    }
    if aws_rule_action(rule) != aws_rule_action(wanted) {
        return false;
    }
    let Some(statement) = rule.get("Statement").and_then(Value::as_object) else {
        return false;
    };
    if !statement.contains_key("OrStatement") || statement.len() != 1 {
        return false;
    }
    let shape = |refs: Vec<&Map<String, Value>>| -> Vec<String> {
        let mut out: Vec<String> = refs
            .into_iter()
            .map(|r| {
                let cfg = r.get("IPSetForwardedIPConfig").and_then(Value::as_object);
                format!(
                    "{}|{}|{}|{}",
                    r.get("ARN").and_then(Value::as_str).unwrap_or(""),
                    cfg.and_then(|c| c.get("HeaderName"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase(),
                    cfg.and_then(|c| c.get("Position"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_uppercase(),
                    cfg.and_then(|c| c.get("FallbackBehavior"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_uppercase(),
                )
            })
            .collect();
        out.sort();
        out
    };
    let rule_shape = shape(aws_rule_ip_set_refs(rule));
    let wanted_shape = shape(aws_rule_ip_set_refs(wanted));
    let stmt_len = statement
        .get("OrStatement")
        .and_then(|o| o.get("Statements"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if stmt_len != wanted_shape.len() || rule_shape != wanted_shape {
        return false;
    }
    let vis = rule.get("VisibilityConfig").and_then(Value::as_object);
    let wanted_vis = wanted.get("VisibilityConfig").and_then(Value::as_object);
    vis.and_then(|v| v.get("SampledRequestsEnabled"))
        .and_then(Value::as_bool)
        == Some(true)
        && vis.and_then(|v| v.get("CloudWatchMetricsEnabled"))
            == wanted_vis.and_then(|v| v.get("CloudWatchMetricsEnabled"))
        && vis
            .and_then(|v| v.get("MetricName"))
            .and_then(Value::as_str)
            == wanted_vis
                .and_then(|v| v.get("MetricName"))
                .and_then(Value::as_str)
}

/// Picks free AWS WAF priorities below the customer's first rule (`pickAwsWafBlocklistPriorities`).
pub fn pick_aws_waf_priorities(
    customer_priorities: &[i64],
    kept_priorities: &[i64],
    count: usize,
) -> Option<Vec<i64>> {
    if count == 0 {
        return Some(Vec::new());
    }
    let used: HashSet<i64> = customer_priorities
        .iter()
        .chain(kept_priorities.iter())
        .copied()
        .collect();
    if customer_priorities.is_empty() {
        let mut picked = Vec::with_capacity(count);
        let limit = (used.len() + count) as i64;
        for p in 0..=limit {
            if picked.len() >= count {
                break;
            }
            if !used.contains(&p) {
                picked.push(p);
            }
        }
        return Some(picked);
    }
    let first = *customer_priorities.iter().min()?;
    let mut picked = Vec::with_capacity(count);
    let mut p = first - 1;
    while p >= 0 && picked.len() < count {
        if !used.contains(&p) {
            picked.push(p);
        }
        p -= 1;
    }
    if picked.len() == count {
        picked.sort_unstable();
        Some(picked)
    } else {
        None
    }
}

/// Result of planning AWS WAF web ACL rule placement (`AwsWafBlocklistRulePlan`).
#[derive(Debug, Clone)]
pub enum AwsWafRulePlan {
    /// Rules placed cleanly.
    Placed {
        /// Full resulting web ACL rules array.
        rules: Vec<Value>,
        /// Whether rules changed vs existing web ACL.
        is_changed: bool,
        /// Assigned priorities by action (`"Block"`, `"Challenge"`).
        priorities: HashMap<String, i64>,
    },
    /// Not enough free priorities below the customer's first rule.
    NoFreePriority {
        /// Customer's lowest rule priority.
        first_priority: i64,
        /// How many free priorities OneUptime needed.
        needed: usize,
    },
}

/// Plans OneUptime's rules in an AWS WAF web ACL (`planAwsWafBlocklistRules`).
pub fn plan_aws_waf_rules(
    existing_rules: &[Value],
    wanted: &[(Action, String, String, String)], // (action, rule_name, ipv4_arn, ipv6_arn)
    client_address: ClientAddress,
) -> AwsWafRulePlan {
    let own_names: HashSet<&str> = wanted.iter().map(|(_, n, _, _)| n.as_str()).collect();
    let customer_priorities: Vec<i64> = existing_rules
        .iter()
        .filter(|r| {
            !r.get("Name")
                .and_then(Value::as_str)
                .is_some_and(|n| own_names.contains(n))
        })
        .filter_map(|r| r.get("Priority").and_then(Value::as_i64))
        .collect();

    let mut result = existing_rules.to_vec();
    let mut kept_priorities = Vec::new();
    let mut missing: Vec<&(Action, String, String, String)> = Vec::new();
    let mut priorities: HashMap<String, i64> = HashMap::new();
    let mut is_changed = false;

    for spec in wanted {
        let (action, name, v4, v6) = spec;
        let idx = result
            .iter()
            .position(|r| r.get("Name").and_then(Value::as_str) == Some(name.as_str()));
        let priority = idx.and_then(|i| result[i].get("Priority").and_then(Value::as_i64));
        let (Some(i), Some(prio)) = (idx, priority) else {
            if let Some(i) = idx {
                result.remove(i);
            }
            missing.push(spec);
            continue;
        };
        kept_priorities.push(prio);
        priorities.insert(action.as_str().to_string(), prio);
        let built = build_aws_waf_rule(name, *action, prio, v4, v6, client_address);
        if !is_aws_waf_rule_current(&result[i], &built) {
            if let (Some(existing_obj), Some(built_obj)) =
                (result[i].as_object().cloned(), built.as_object())
            {
                let mut merged = existing_obj;
                for (k, v) in built_obj {
                    merged.insert(k.clone(), v.clone());
                }
                result[i] = Value::Object(merged);
            } else {
                result[i] = built;
            }
            is_changed = true;
        }
    }

    if missing.is_empty() {
        return AwsWafRulePlan::Placed {
            rules: result,
            is_changed,
            priorities,
        };
    }

    let Some(free) = pick_aws_waf_priorities(&customer_priorities, &kept_priorities, missing.len())
    else {
        return AwsWafRulePlan::NoFreePriority {
            first_priority: customer_priorities.into_iter().min().unwrap_or(0),
            needed: missing.len(),
        };
    };

    for (spec, prio) in missing.into_iter().zip(free) {
        let (action, name, v4, v6) = spec;
        priorities.insert(action.as_str().to_string(), prio);
        result.push(build_aws_waf_rule(
            name,
            *action,
            prio,
            v4,
            v6,
            client_address,
        ));
    }

    AwsWafRulePlan::Placed {
        rules: result,
        is_changed: true,
        priorities,
    }
}

/// Removes OneUptime's rules from a web ACL's rules array (`withoutAwsWafBlocklistRules`).
pub fn without_aws_waf_rules(rules: &[Value], names: &AwsWafRuleNames) -> Vec<Value> {
    rules
        .iter()
        .filter(|r| {
            let name = r.get("Name").and_then(Value::as_str).unwrap_or("");
            name != names.block && name != names.challenge
        })
        .cloned()
        .collect()
}

// ---------- Azure WAF types & analyzers ----------

/// Azure Application Gateway WAF ARM type.
pub const AZURE_APP_GATEWAY_WAF_TYPE: &str =
    "Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies";
/// Azure Front Door WAF ARM type.
pub const AZURE_FRONT_DOOR_WAF_TYPE: &str =
    "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies";
/// Azure Application Gateway WAF API version.
pub const AZURE_APP_GATEWAY_WAF_API_VERSION: &str = "2026-03-01";
/// Azure Front Door WAF API version.
pub const AZURE_FRONT_DOOR_WAF_API_VERSION: &str = "2025-11-01";
/// Maximum custom rules in an Azure WAF policy.
pub const AZURE_WAF_MAX_CUSTOM_RULES: usize = 100;
/// Lowest Azure custom rule priority.
pub const AZURE_WAF_LOWEST_PRIORITY: i64 = 1;
/// Highest Azure custom rule priority.
pub const AZURE_WAF_HIGHEST_PRIORITY: i64 = 100;
/// Max rules OneUptime creates in one Azure WAF policy.
pub const AZURE_WAF_MAX_ONEUPTIME_RULES: usize = 10;
/// Max addresses per Application Gateway rule (older CRS).
pub const AZURE_APP_GATEWAY_ADDRS_PER_RULE: usize = 540;
/// Max addresses per Application Gateway rule (CRS >= 3.2 / DRS).
pub const AZURE_APP_GATEWAY_ADDRS_PER_RULE_NEWER: usize = 600;
/// Max addresses per Front Door rule.
pub const AZURE_FRONT_DOOR_ADDRS_PER_RULE: usize = 600;
/// Custom role name for Azure WAF blocklist access.
pub const AZURE_WAF_BLOCKLIST_ROLE: &str = "OneUptime WAF Blocklist";

/// Azure WAF policy kind (`AzureWafPolicyKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AzureWafPolicyKind {
    /// Application Gateway WAF policy.
    ApplicationGateway,
    /// Front Door WAF policy.
    FrontDoor,
}

impl AzureWafPolicyKind {
    /// Wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApplicationGateway => "applicationGateway",
            Self::FrontDoor => "frontDoor",
        }
    }

    /// ARM resource type.
    pub const fn resource_type(self) -> &'static str {
        match self {
            Self::ApplicationGateway => AZURE_APP_GATEWAY_WAF_TYPE,
            Self::FrontDoor => AZURE_FRONT_DOOR_WAF_TYPE,
        }
    }

    /// ARM API version.
    pub const fn api_version(self) -> &'static str {
        match self {
            Self::ApplicationGateway => AZURE_APP_GATEWAY_WAF_API_VERSION,
            Self::FrontDoor => AZURE_FRONT_DOOR_WAF_API_VERSION,
        }
    }

    /// Required read & write ARM actions (`getAzureWafRequiredActions`).
    pub fn required_actions(self) -> [String; 2] {
        [
            format!("{}/read", self.resource_type()),
            format!("{}/write", self.resource_type()),
        ]
    }

    /// Match variable for `client_address` (`getAzureWafMatchVariable`).
    pub const fn match_variable(self, client_address: ClientAddress) -> &'static str {
        match self {
            Self::ApplicationGateway => "RemoteAddr",
            Self::FrontDoor => match client_address {
                ClientAddress::ForwardedClient => "RemoteAddr",
                _ => "SocketAddr",
            },
        }
    }
}

/// Parsed Azure WAF policy ARM reference (`AzureWafPolicyRef`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureWafPolicyRef {
    /// Canonical ARM resource ID.
    pub id: String,
    /// Subscription GUID (lowercase).
    pub subscription_id: String,
    /// Resource group name.
    pub resource_group: String,
    /// Policy name.
    pub name: String,
    /// Policy kind.
    pub kind: AzureWafPolicyKind,
}

fn is_word_with(text: &str, extra: &[char]) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || extra.contains(&c))
}

/// Parses an Azure WAF policy ARM resource ID (`parseAzureWafPolicyId`).
pub fn parse_azure_waf_policy_id(value: &str) -> Option<AzureWafPolicyRef> {
    let segments: Vec<&str> = js_trim(value)
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let [subs, sub_id, rgs, rg, providers, net, type_name, name] = segments.as_slice() else {
        return None;
    };
    let kind = if type_name.eq_ignore_ascii_case("ApplicationGatewayWebApplicationFirewallPolicies")
    {
        AzureWafPolicyKind::ApplicationGateway
    } else if type_name.eq_ignore_ascii_case("FrontDoorWebApplicationFirewallPolicies") {
        AzureWafPolicyKind::FrontDoor
    } else {
        return None;
    };
    let sub_lower = sub_id.to_ascii_lowercase();
    let valid = subs.eq_ignore_ascii_case("subscriptions")
        && rgs.eq_ignore_ascii_case("resourcegroups")
        && providers.eq_ignore_ascii_case("providers")
        && net.eq_ignore_ascii_case("microsoft.network")
        && is_lower_uuid(&sub_lower)
        && (1..=90).contains(&rg.len())
        && is_word_with(rg, &['.', '(', ')', '-'])
        && (1..=128).contains(&name.len())
        && is_word_with(name, &['.', '-']);
    valid.then(|| AzureWafPolicyRef {
        id: format!(
            "/subscriptions/{sub_lower}/resourceGroups/{rg}/providers/{}/{name}",
            kind.resource_type()
        ),
        subscription_id: sub_lower,
        resource_group: (*rg).to_string(),
        name: (*name).to_string(),
        kind,
    })
}

/// OneUptime rule name in an Azure WAF policy (`getAzureWafRuleName`).
pub fn azure_waf_rule_name(suffix: &str, index: i64) -> String {
    format!("OneUptime{suffix}Block{index}")
}

/// Parses a OneUptime Azure WAF rule index for `suffix` (`readAzureWafRuleIndex`).
pub fn read_azure_waf_rule_index(name: &str, suffix: &str) -> Option<i64> {
    let trimmed = name.trim();
    let rest = trimmed.strip_prefix("OneUptime")?;
    let rest = rest.strip_prefix(suffix)?;
    let digits = rest.strip_prefix("Block")?;
    if digits.is_empty()
        || digits.len() > 3
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    digits.parse::<i64>().ok()
}

/// Converts a block value for Azure WAF (`toAzureWafAddress`).
pub fn to_azure_waf_address(kind: AzureWafPolicyKind, value: &str) -> Option<String> {
    let read = read_value(value)?;
    let block = read.block?;
    if block.prefix_length == 0 {
        return None;
    }
    if kind == AzureWafPolicyKind::ApplicationGateway && block.family != AddressFamily::V4 {
        return None;
    }
    Some(read.value)
}

/// Builds an Azure WAF custom rule JSON object (`buildAzureWafRule`).
pub fn build_azure_waf_rule(
    kind: AzureWafPolicyKind,
    name: &str,
    priority: i64,
    values: &[String],
    match_variable: &str,
) -> Value {
    let filtered: Vec<String> = values
        .iter()
        .filter_map(|v| to_azure_waf_address(kind, v))
        .collect();
    if kind == AzureWafPolicyKind::ApplicationGateway {
        json!({
            "name": name,
            "priority": priority,
            "ruleType": "MatchRule",
            "action": "Block",
            "state": "Enabled",
            "matchConditions": [{
                "matchVariables": [{ "variableName": "RemoteAddr" }],
                "operator": "IPMatch",
                "negationConditon": false,
                "matchValues": filtered,
                "transforms": [],
            }]
        })
    } else {
        json!({
            "name": name,
            "priority": priority,
            "enabledState": "Enabled",
            "ruleType": "MatchRule",
            "action": "Block",
            "matchConditions": [{
                "matchVariable": match_variable,
                "operator": "IPMatch",
                "negateCondition": false,
                "matchValue": filtered,
                "transforms": [],
            }]
        })
    }
}

/// Recorded Azure WAF rule stored in `ruleDetails` (`AzureWafRecordedRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureWafRecordedRule {
    /// Rule index.
    pub index: i64,
    /// Rule name.
    pub name: String,
    /// Priority.
    pub priority: i64,
    /// Values written to the rule.
    pub values: Vec<String>,
}

/// Drift kind for an Azure WAF rule (`AzureWafRuleDrift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AzureWafRuleDrift {
    /// Turned off by hand.
    TurnedOff,
    /// Changed by hand.
    Changed,
    /// Deleted by hand.
    Deleted,
}

impl AzureWafRuleDrift {
    /// Wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TurnedOff => "turnedOff",
            Self::Changed => "changed",
            Self::Deleted => "deleted",
        }
    }

    /// Parses a wire string.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "turnedOff" => Some(Self::TurnedOff),
            "changed" => Some(Self::Changed),
            "deleted" => Some(Self::Deleted),
            _ => None,
        }
    }
}

/// Persisted Azure WAF policy state in `SecurityBlockCloudWaf.ruleDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureWafRuleDetails {
    /// Policy kind.
    pub kind: AzureWafPolicyKind,
    /// Last written match variable (`"RemoteAddr"` or `"SocketAddr"`).
    pub match_variable: String,
    /// Max addresses per rule.
    pub addresses_per_rule: usize,
    /// Max rules OneUptime may take.
    pub max_rules: usize,
    /// Rules OneUptime last wrote.
    pub rules: Vec<AzureWafRecordedRule>,
    /// Next rule index.
    pub next_index: i64,
    /// Drifted rules by name.
    pub drift: Vec<(String, AzureWafRuleDrift)>,
    /// Available free priorities.
    pub free_priorities: Vec<i64>,
    /// Whether the last write could not place a block for want of a free priority.
    pub is_waiting_for_priority: bool,
    /// Policy enabled switch.
    pub policy_enabled: bool,
    /// Policy mode (`"Prevention"` / `"Detection"`).
    pub policy_mode: String,
    /// Whether policy is attached to a gateway / listener / domain.
    pub policy_attached: bool,
    /// Provisioning state.
    pub policy_provisioning_state: String,
    /// SKU name.
    pub policy_sku_name: String,
}

impl AzureWafRuleDetails {
    /// Parses stored JSON (`readAzureWafRuleDetails`).
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let kind = match obj.get("kind").and_then(Value::as_str) {
            Some("applicationGateway") => AzureWafPolicyKind::ApplicationGateway,
            Some("frontDoor") => AzureWafPolicyKind::FrontDoor,
            _ => return None,
        };
        let rules = obj
            .get("rules")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| {
                        let r = entry.as_object()?;
                        Some(AzureWafRecordedRule {
                            index: r.get("index")?.as_i64()?,
                            name: r
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string(),
                            priority: r.get("priority")?.as_i64()?,
                            values: r
                                .get("values")
                                .and_then(Value::as_array)
                                .map(|vs| {
                                    vs.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .collect()
                                })
                                .unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let drift = obj
            .get("drift")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| {
                        let d = entry.as_object()?;
                        let kind = AzureWafRuleDrift::parse(d.get("drift")?.as_str()?)?;
                        let name = d
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        Some((name, kind))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let policy = obj.get("policy").and_then(Value::as_object);
        let match_variable =
            if obj.get("matchVariable").and_then(Value::as_str) == Some("RemoteAddr") {
                "RemoteAddr".to_string()
            } else {
                "SocketAddr".to_string()
            };
        Some(Self {
            kind,
            match_variable,
            addresses_per_rule: obj
                .get("addressesPerRule")
                .and_then(Value::as_u64)
                .filter(|&n| n > 0)
                .map_or(AZURE_APP_GATEWAY_ADDRS_PER_RULE, |n| n as usize),
            max_rules: obj
                .get("maxRules")
                .and_then(Value::as_u64)
                .map_or(AZURE_WAF_MAX_ONEUPTIME_RULES, |n| n as usize),
            rules,
            next_index: obj.get("nextIndex").and_then(Value::as_i64).unwrap_or(1),
            drift,
            free_priorities: obj
                .get("freePriorities")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default(),
            is_waiting_for_priority: obj
                .get("isWaitingForPriority")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            policy_enabled: policy
                .and_then(|p| p.get("isEnabled"))
                .and_then(Value::as_bool)
                != Some(false),
            policy_mode: policy
                .and_then(|p| p.get("mode"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Prevention")
                .to_string(),
            policy_attached: policy
                .and_then(|p| p.get("isAttached"))
                .and_then(Value::as_bool)
                != Some(false),
            policy_provisioning_state: policy
                .and_then(|p| p.get("provisioningState"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
            policy_sku_name: policy
                .and_then(|p| p.get("skuName"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        })
    }

    /// Serializes to JSON (`toAzureWafRuleDetailsJson`).
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "matchVariable": self.match_variable,
            "addressesPerRule": self.addresses_per_rule,
            "maxRules": self.max_rules,
            "rules": self.rules.iter().map(|r| json!({
                "index": r.index,
                "name": r.name,
                "priority": r.priority,
                "values": r.values,
            })).collect::<Vec<_>>(),
            "nextIndex": self.next_index,
            "drift": self.drift.iter().map(|(name, d)| json!({
                "name": name,
                "drift": d.as_str(),
            })).collect::<Vec<_>>(),
            "freePriorities": self.free_priorities,
            "isWaitingForPriority": self.is_waiting_for_priority,
            "policy": {
                "isEnabled": self.policy_enabled,
                "mode": self.policy_mode,
                "isAttached": self.policy_attached,
                "provisioningState": self.policy_provisioning_state,
                "skuName": self.policy_sku_name,
            }
        })
    }
}

/// Classification of one of OneUptime's rules found in an Azure WAF policy (`AzureWafOwnRuleState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AzureWafOwnRuleState {
    /// Active and matching expected variable.
    InForce,
    /// Enabled with previously written match variable; needs rewrite after user changed Client Address.
    ToRewrite,
    /// Disabled by hand.
    TurnedOff,
    /// Modified by hand.
    Changed,
}

/// One of OneUptime's custom rules found in an Azure WAF policy (`AzureWafOwnRule`).
#[derive(Debug, Clone)]
pub struct AzureWafOwnRule {
    /// Rule index.
    pub index: i64,
    /// Rule name.
    pub name: String,
    /// Rule priority.
    pub priority: i64,
    /// Classified state.
    pub state: AzureWafOwnRuleState,
    /// Deduplicated canonical addresses held by the rule.
    pub values: Vec<String>,
    /// Raw JSON object as Azure returned it.
    pub json: Value,
}

/// Policy-level facts read from Azure ARM JSON (`AzureWafPolicyFacts`).
#[derive(Debug, Clone)]
pub struct AzureWafPolicyFacts {
    /// All custom rules in the policy.
    pub custom_rules: Vec<Value>,
    /// Policy enabled state.
    pub is_enabled: bool,
    /// `"Prevention"` or `"Detection"`.
    pub mode: String,
    /// Provisioning state (`Succeeded`, `Updating`, `Failed`, ...).
    pub provisioning_state: String,
    /// Resource state (`Enabled`, `Enabling`, ...).
    pub resource_state: String,
    /// Whether attached to a gateway, listener, path rule, or Front Door domain.
    pub is_attached: bool,
    /// Max addresses per rule.
    pub addresses_per_rule: usize,
    /// SKU name.
    pub sku_name: String,
    /// ETag for `If-Match`.
    pub etag: String,
}

/// Full analysis of an Azure WAF policy (`AzureWafPolicyAnalysis`).
#[derive(Debug, Clone)]
pub struct AzureWafPolicyAnalysis {
    /// Policy facts.
    pub facts: AzureWafPolicyFacts,
    /// OneUptime's rules currently present, sorted by index.
    pub own: Vec<AzureWafOwnRule>,
    /// OneUptime's rules recorded previously but missing now.
    pub deleted: Vec<AzureWafRecordedRule>,
    /// Customer's / other projects' rules.
    pub others: Vec<Value>,
    /// Lowest priority of any Allow rule among `others`.
    pub pass_priority: Option<i64>,
    /// Free priorities below `pass_priority`.
    pub free_priorities: Vec<i64>,
    /// Max OneUptime rules allowed here.
    pub max_rules: usize,
    /// Next rule index.
    pub next_index: i64,
}

fn unique_waf_values(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for v in values {
        let key = value_key(&v);
        if seen.insert(key) {
            out.push(v);
        }
    }
    out
}

/// Analyzes an Azure WAF policy JSON (`analyzeAzureWafPolicy`).
pub fn analyze_azure_waf_policy(
    kind: AzureWafPolicyKind,
    policy: &Value,
    suffix: &str,
    expected_variable: &str,
    details: Option<&AzureWafRuleDetails>,
) -> AzureWafPolicyAnalysis {
    let props = policy.get("properties").and_then(Value::as_object);
    let settings = props
        .and_then(|p| p.get("policySettings"))
        .and_then(Value::as_object);
    let is_gateway = kind == AzureWafPolicyKind::ApplicationGateway;
    let custom_rules: Vec<Value> = if is_gateway {
        props
            .and_then(|p| p.get("customRules"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    } else {
        props
            .and_then(|p| p.get("customRules"))
            .and_then(|c| c.get("rules"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let arr_len = |key: &str| {
        props
            .and_then(|p| p.get(key))
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    let attachments = if is_gateway {
        arr_len("applicationGateways")
            + arr_len("httpListeners")
            + arr_len("pathBasedRules")
            + arr_len("applicationGatewayForContainers")
    } else {
        arr_len("frontendEndpointLinks")
            + arr_len("securityPolicyLinks")
            + arr_len("routingRuleLinks")
    };
    let newer_rule_set = is_gateway
        && props
            .and_then(|p| p.get("managedRules"))
            .and_then(|m| m.get("managedRuleSets"))
            .and_then(Value::as_array)
            .is_some_and(|sets| {
                sets.iter().any(|set| {
                    let rt = set
                        .get("ruleSetType")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let ver = set
                        .get("ruleSetVersion")
                        .and_then(Value::as_str)
                        .and_then(|s| s.trim().parse::<f64>().ok())
                        .unwrap_or(0.0);
                    rt == "microsoft_defaultruleset" || (rt == "owasp" && ver >= 3.2)
                })
            });
    let facts = AzureWafPolicyFacts {
        custom_rules: custom_rules.clone(),
        is_enabled: if is_gateway {
            settings
                .and_then(|s| s.get("state"))
                .and_then(Value::as_str)
                != Some("Disabled")
        } else {
            settings
                .and_then(|s| s.get("enabledState"))
                .and_then(Value::as_str)
                != Some("Disabled")
        },
        mode: settings
            .and_then(|s| s.get("mode"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Prevention")
            .to_string(),
        provisioning_state: props
            .and_then(|p| p.get("provisioningState"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        resource_state: props
            .and_then(|p| p.get("resourceState"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        is_attached: attachments > 0,
        addresses_per_rule: if is_gateway {
            if newer_rule_set {
                AZURE_APP_GATEWAY_ADDRS_PER_RULE_NEWER
            } else {
                AZURE_APP_GATEWAY_ADDRS_PER_RULE
            }
        } else {
            AZURE_FRONT_DOOR_ADDRS_PER_RULE
        },
        sku_name: policy
            .get("sku")
            .and_then(|s| s.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        etag: policy
            .get("etag")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
    };

    let last_var = details.map(|d| d.match_variable.as_str()).unwrap_or("");
    let mut own = Vec::new();
    let mut others = Vec::new();
    for rule in &custom_rules {
        let name = rule
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let priority = rule.get("priority").and_then(Value::as_i64);
        let Some(index) = read_azure_waf_rule_index(name, suffix) else {
            others.push(rule.clone());
            continue;
        };
        let Some(priority) = priority else {
            others.push(rule.clone());
            continue;
        };
        let conditions = rule
            .get("matchConditions")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let cond = conditions.first().and_then(Value::as_object);
        let action = rule
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let (match_var, raw_vals, is_negated) = if is_gateway {
            let vars = cond
                .and_then(|c| c.get("matchVariables"))
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mv = if vars.len() == 1
                && vars[0]
                    .get("selector")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .is_empty()
            {
                vars[0]
                    .get("variableName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            } else {
                None
            };
            let rv = cond
                .and_then(|c| c.get("matchValues"))
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let neg = cond
                .and_then(|c| c.get("negationConditon"))
                .and_then(Value::as_bool)
                == Some(true);
            (mv, rv, neg)
        } else {
            let mv = cond
                .and_then(|c| c.get("matchVariable"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let rv = cond
                .and_then(|c| c.get("matchValue"))
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let neg = cond
                .and_then(|c| c.get("negateCondition"))
                .and_then(Value::as_bool)
                == Some(true);
            (mv, rv, neg)
        };
        let values: Vec<String> = raw_vals
            .iter()
            .filter_map(Value::as_str)
            .filter_map(read_value)
            .map(|r| r.value)
            .collect();
        let is_enabled = if is_gateway {
            rule.get("state").and_then(Value::as_str).map(str::trim) != Some("Disabled")
        } else {
            rule.get("enabledState")
                .and_then(Value::as_str)
                .map(str::trim)
                != Some("Disabled")
        };
        let rule_type = rule
            .get("ruleType")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("MatchRule");
        let is_block_of_addrs = conditions.len() == 1
            && cond
                .and_then(|c| c.get("operator"))
                .and_then(Value::as_str)
                .map(str::trim)
                == Some("IPMatch")
            && !is_negated
            && action == "Block"
            && rule_type == "MatchRule"
            && match_var.is_some();
        let is_ours_to_read = matches!(match_var, Some("RemoteAddr" | "SocketAddr"));
        let state = if !is_block_of_addrs || !is_ours_to_read {
            AzureWafOwnRuleState::Changed
        } else if match_var != Some(expected_variable) {
            if match_var != Some(last_var) {
                AzureWafOwnRuleState::Changed
            } else if is_enabled {
                AzureWafOwnRuleState::ToRewrite
            } else {
                AzureWafOwnRuleState::TurnedOff
            }
        } else if is_enabled {
            AzureWafOwnRuleState::InForce
        } else {
            AzureWafOwnRuleState::TurnedOff
        };
        own.push(AzureWafOwnRule {
            index,
            name: name.to_string(),
            priority,
            state,
            values: unique_waf_values(values),
            json: rule.clone(),
        });
    }
    own.sort_by_key(|r| r.index);

    let live_indexes: HashSet<i64> = own.iter().map(|r| r.index).collect();
    let deleted: Vec<AzureWafRecordedRule> = details
        .map(|d| {
            d.rules
                .iter()
                .filter(|r| !live_indexes.contains(&r.index))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let used_priorities: Vec<i64> = custom_rules
        .iter()
        .filter_map(|r| r.get("priority").and_then(Value::as_i64))
        .collect();
    let pass_priority = others
        .iter()
        .filter(|r| r.get("action").and_then(Value::as_str).map(str::trim) == Some("Allow"))
        .filter_map(|r| r.get("priority").and_then(Value::as_i64))
        .min();
    let max_rules =
        AZURE_WAF_MAX_ONEUPTIME_RULES.min(AZURE_WAF_MAX_CUSTOM_RULES.saturating_sub(others.len()));
    let free = free_priorities(
        &used_priorities,
        pass_priority,
        AZURE_WAF_LOWEST_PRIORITY,
        AZURE_WAF_HIGHEST_PRIORITY,
        AZURE_WAF_MAX_ONEUPTIME_RULES,
    );
    let mut next_index = details.map_or(1, |d| d.next_index).max(1);
    for r in &own {
        next_index = next_index.max(r.index + 1);
    }
    for r in &deleted {
        next_index = next_index.max(r.index + 1);
    }

    AzureWafPolicyAnalysis {
        facts,
        own,
        deleted,
        others,
        pass_priority,
        free_priorities: free,
        max_rules,
        next_index,
    }
}

/// Builds the full Azure WAF policy PUT body (`buildAzureWafPolicyWrite`).
pub fn build_azure_waf_policy_write(
    kind: AzureWafPolicyKind,
    policy: &Value,
    custom_rules: Vec<Value>,
) -> Value {
    let mut copy = policy.clone();
    if let Some(obj) = copy.as_object_mut() {
        obj.remove("etag");
        let mut properties = obj
            .get("properties")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let read_only: &[&str] = match kind {
            AzureWafPolicyKind::ApplicationGateway => &[
                "provisioningState",
                "resourceState",
                "applicationGateways",
                "httpListeners",
                "pathBasedRules",
                "applicationGatewayForContainers",
            ],
            AzureWafPolicyKind::FrontDoor => &[
                "provisioningState",
                "resourceState",
                "frontendEndpointLinks",
                "routingRuleLinks",
                "securityPolicyLinks",
            ],
        };
        for key in read_only {
            properties.remove(*key);
        }
        let cleaned_rules: Vec<Value> = custom_rules
            .into_iter()
            .map(|mut r| {
                if let Some(m) = r.as_object_mut() {
                    m.remove("etag");
                }
                r
            })
            .collect();
        if kind == AzureWafPolicyKind::ApplicationGateway {
            properties.insert("customRules".to_string(), Value::Array(cleaned_rules));
            if let Some(sets) = properties
                .get_mut("managedRules")
                .and_then(Value::as_object_mut)
                .and_then(|m| m.get_mut("managedRuleSets"))
                .and_then(Value::as_array_mut)
            {
                for set in sets {
                    if let Some(m) = set.as_object_mut() {
                        m.remove("computedDisabledRules");
                    }
                }
            }
        } else {
            let mut cr = properties
                .get("customRules")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            cr.insert("rules".to_string(), Value::Array(cleaned_rules));
            properties.insert("customRules".to_string(), Value::Object(cr));
        }
        obj.insert("properties".to_string(), Value::Object(properties));
    }
    copy
}

/// Wildcard matcher for Azure RBAC action strings (linear-time, case-insensitive)
/// (`isAzureActionPermitted`).
pub fn is_azure_action_permitted(action: &str, permissions: &[(Vec<String>, Vec<String>)]) -> bool {
    let action_lower = action.to_ascii_lowercase();
    permissions.iter().any(|(actions, not_actions)| {
        actions
            .iter()
            .any(|p| wildcard_match(&p.trim().to_ascii_lowercase(), &action_lower))
            && !not_actions
                .iter()
                .any(|p| wildcard_match(&p.trim().to_ascii_lowercase(), &action_lower))
    })
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Azure Cloud Shell command granting access to one policy (`getAzureWafPolicyAccessCommand`).
pub fn azure_waf_policy_access_command(client_id: &str, policy: &AzureWafPolicyRef) -> String {
    let actions = [
        "Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies/read",
        "Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies/write",
        "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/read",
        "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/write",
    ]
    .iter()
    .map(|a| format!("\"{a}\""))
    .collect::<Vec<_>>()
    .join(", ");
    let desc = "OneUptime: read and write the Azure WAF policies it enforces your blocklist in. It changes only its own rules.";
    [
        format!("SCOPE=\"/subscriptions/{}\"", policy.subscription_id),
        format!("ROLE=$(az role definition list --custom-role-only true --name \"{AZURE_WAF_BLOCKLIST_ROLE}\" --scope \"$SCOPE\" --query \"[0]\" --output json)"),
        format!("if [ -z \"$ROLE\" ] || [ \"$ROLE\" = \"null\" ]; then ROLE=$(az role definition list --custom-role-only true --name \"{AZURE_WAF_BLOCKLIST_ROLE}\" --query \"[0]\" --output json); fi"),
        "if [ -n \"$ROLE\" ] && [ \"$ROLE\" != \"null\" ]; then".to_string(),
        format!("  az role definition update --role-definition \"$(echo \"$ROLE\" | jq --arg scope \"$SCOPE\" '{{Id: .id, RoleName: .roleName, IsCustom: true, Description: \"{desc}\", Actions: [{actions}], NotActions: [], AssignableScopes: ((.assignableScopes + [$scope]) | unique)}}')\" > /dev/null"),
        "else".to_string(),
        format!("  az role definition create --role-definition \"$(jq -n --arg scope \"$SCOPE\" '{{Name: \"{AZURE_WAF_BLOCKLIST_ROLE}\", IsCustom: true, Description: \"{desc}\", Actions: [{actions}], NotActions: [], AssignableScopes: [$scope]}}')\" > /dev/null"),
        "fi".to_string(),
        format!("az role assignment create --assignee \"{client_id}\" --role \"{AZURE_WAF_BLOCKLIST_ROLE}\" --scope \"{}\" > /dev/null", policy.id),
    ]
    .join("\n")
}

// ---------- Google Cloud Armor types & analyzers ----------

/// Cloud Armor IP ranges per rule.
pub const CLOUD_ARMOR_ADDRESSES_PER_RULE: usize = 10;
/// Lowest Cloud Armor rule priority.
pub const CLOUD_ARMOR_LOWEST_PRIORITY: i64 = 0;
/// Highest Cloud Armor rule priority (below default rule 2147483647).
pub const CLOUD_ARMOR_HIGHEST_PRIORITY: i64 = 2_147_483_646;
/// Max rules OneUptime takes in rules mode.
pub const CLOUD_ARMOR_MAX_ONEUPTIME_RULES: usize = 20;
/// Block action in Cloud Armor.
pub const CLOUD_ARMOR_BLOCK_ACTION: &str = "deny(403)";
/// Cloud Armor Enterprise IPv4 address group capacity.
pub const CLOUD_ARMOR_IPV4_GROUP_CAPACITY: usize = 10_000;
/// Cloud Armor Enterprise IPv6 address group capacity.
pub const CLOUD_ARMOR_IPV6_GROUP_CAPACITY: usize = 2_000;
/// Cloud Armor address group description.
pub const CLOUD_ARMOR_ADDRESS_GROUP_DESCRIPTION: &str =
    "Kept by OneUptime from your project's blocklist. Changes made here are replaced.";
/// Custom IAM role ID for Cloud Armor blocklist access.
pub const GCP_CLOUD_ARMOR_BLOCKLIST_ROLE_ID: &str = "oneuptimeCloudArmorBlocklist";

/// All IAM permissions of `oneuptimeCloudArmorBlocklist`.
pub const GCP_CLOUD_ARMOR_BLOCKLIST_PERMISSIONS: [&str; 14] = [
    "compute.securityPolicies.get",
    "compute.securityPolicies.update",
    "compute.regionSecurityPolicies.get",
    "compute.regionSecurityPolicies.update",
    "compute.globalOperations.get",
    "compute.regionOperations.get",
    "compute.projects.get",
    "networksecurity.addressGroups.get",
    "networksecurity.addressGroups.list",
    "networksecurity.addressGroups.create",
    "networksecurity.addressGroups.update",
    "networksecurity.addressGroups.delete",
    "networksecurity.addressGroups.use",
    "networksecurity.operations.get",
];

/// Cloud Armor storage mode (`CloudArmorBlocklistMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudArmorMode {
    /// Enterprise global backend policy: two shared address groups + one rule.
    AddressGroups,
    /// Standard / edge / regional policy: up to 20 rules of 10 ranges each.
    Rules,
}

impl CloudArmorMode {
    /// Wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AddressGroups => "addressGroups",
            Self::Rules => "rules",
        }
    }
}

/// Parsed Cloud Armor policy reference (`CloudArmorPolicyRef`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudArmorPolicyRef {
    /// Relative policy ID (`projects/<p>/global/securityPolicies/<n>` or `.../regions/<r>/...`).
    pub id: String,
    /// GCP project ID.
    pub project: String,
    /// Region, or `None` for global.
    pub region: Option<String>,
    /// Policy name.
    pub name: String,
}

fn is_gcp_project(p: &str) -> bool {
    let b = p.as_bytes();
    (6..=30).contains(&b.len())
        && b.first().is_some_and(u8::is_ascii_lowercase)
        && b.last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn is_gcp_name(n: &str) -> bool {
    let b = n.as_bytes();
    (1..=63).contains(&b.len())
        && b.first().is_some_and(u8::is_ascii_lowercase)
        && b.last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn is_gcp_region(r: &str) -> bool {
    let parts: Vec<&str> = r.split('-').collect();
    parts.len() >= 2
        && !parts[0].is_empty()
        && parts[0].bytes().all(|b| b.is_ascii_lowercase())
        && parts[1..].iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Parses a Cloud Armor policy ID (`parseCloudArmorPolicyId`).
pub fn parse_cloud_armor_policy_id(value: &str) -> Option<CloudArmorPolicyRef> {
    let text = js_trim(value);
    let start = text.find("projects/")?;
    let segments: Vec<&str> = text[start..].split('/').filter(|s| !s.is_empty()).collect();
    let (project, region, name) = match segments.as_slice() {
        ["projects", project, "global", "securityPolicies", name] => (*project, None, *name),
        ["projects", project, "regions", region, "securityPolicies", name] => {
            (*project, Some(*region), *name)
        }
        _ => return None,
    };
    if !is_gcp_project(project) || !is_gcp_name(name) || !region.is_none_or(is_gcp_region) {
        return None;
    }
    Some(CloudArmorPolicyRef {
        id: match region {
            Some(r) => format!("projects/{project}/regions/{r}/securityPolicies/{name}"),
            None => format!("projects/{project}/global/securityPolicies/{name}"),
        },
        project: project.to_string(),
        region: region.map(str::to_string),
        name: name.to_string(),
    })
}

/// Cloud Armor CEL address attribute (`getCloudArmorAddressAttribute`).
pub const fn cloud_armor_address_attribute(client_address: ClientAddress) -> &'static str {
    if matches!(client_address, ClientAddress::UserIp) {
        "origin.user_ip"
    } else {
        "origin.ip"
    }
}

/// Formats a block value as a Cloud Armor CIDR range (`toCloudArmorRange`).
pub fn to_cloud_armor_range(value: &str) -> Option<String> {
    to_aws_waf_address(value)
}

/// Cloud Armor shared address group names for `suffix` (`getCloudArmorAddressGroupNames`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudArmorGroupNames {
    /// IPv4 address group name.
    pub ipv4: String,
    /// IPv6 address group name.
    pub ipv6: String,
}

impl CloudArmorGroupNames {
    /// Names for project suffix.
    pub fn for_suffix(suffix: &str) -> Self {
        Self {
            ipv4: format!("oneuptime-{suffix}-block-ipv4"),
            ipv6: format!("oneuptime-{suffix}-block-ipv6"),
        }
    }
}

/// Description for a Cloud Armor rules-mode rule (`getCloudArmorRuleDescription`).
pub fn cloud_armor_rule_description(suffix: &str, index: i64) -> String {
    format!(
        "OneUptime blocklist {suffix} #{index}. Managed by OneUptime: changes here are replaced."
    )
}

/// Description for a Cloud Armor address-groups-mode rule (`getCloudArmorGroupRuleDescription`).
pub fn cloud_armor_group_rule_description(suffix: &str) -> String {
    format!(
        "OneUptime blocklist {suffix}, address groups. Managed by OneUptime: changes here are replaced."
    )
}

fn is_hex8(s: &str) -> bool {
    s.len() == 8
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Reads the rule index from a Cloud Armor description for `suffix` (`readCloudArmorRuleIndex`).
pub fn read_cloud_armor_rule_index(description: &str, suffix: &str) -> Option<i64> {
    let trimmed = description.trim();
    let rest = trimmed.strip_prefix("OneUptime blocklist ")?;
    let rest = rest.strip_prefix(suffix)?;
    let rest = rest.strip_prefix(" #")?;
    let digit_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let digits = &rest[..digit_end];
    if digits.is_empty() || digits.len() > 4 || digits.starts_with('0') {
        return None;
    }
    // Check word boundary after digits
    if let Some(next_ch) = rest[digit_end..].chars().next() {
        if next_ch.is_ascii_alphanumeric() || next_ch == '_' {
            return None;
        }
    }
    digits.parse::<i64>().ok()
}

/// Whether `description` is OneUptime's address-group rule for `suffix` (`isCloudArmorGroupRule`).
pub fn is_cloud_armor_group_rule(description: &str, suffix: &str) -> bool {
    let trimmed = description.trim();
    let Some(rest) = trimmed.strip_prefix("OneUptime blocklist ") else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(suffix) else {
        return false;
    };
    let Some(after) = rest.strip_prefix(", address groups") else {
        return false;
    };
    after
        .chars()
        .next()
        .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
}

/// Whether `description` belongs to ANY OneUptime project (`isAnyOneUptimeCloudArmorRule`).
pub fn is_any_oneuptime_cloud_armor_rule(description: &str) -> bool {
    let trimmed = description.trim();
    let Some(rest) = trimmed.strip_prefix("OneUptime blocklist ") else {
        return false;
    };
    if rest.len() < 8 {
        return false;
    }
    let suffix = &rest[..8];
    is_hex8(suffix)
        && (read_cloud_armor_rule_index(trimmed, suffix).is_some()
            || is_cloud_armor_group_rule(trimmed, suffix))
}

/// Builds the Cloud Armor rule referencing address groups (`buildCloudArmorGroupRule`).
pub fn build_cloud_armor_group_rule(priority: i64, suffix: &str, attribute: &str) -> Value {
    let groups = CloudArmorGroupNames::for_suffix(suffix);
    json!({
        "priority": priority,
        "description": cloud_armor_group_rule_description(suffix),
        "action": CLOUD_ARMOR_BLOCK_ACTION,
        "preview": false,
        "match": {
            "expr": {
                "expression": format!(
                    "evaluateAddressGroup('{}', {attribute}) || evaluateAddressGroup('{}', {attribute})",
                    groups.ipv4, groups.ipv6
                )
            }
        }
    })
}

/// Builds a Cloud Armor rules-mode rule (`buildCloudArmorRule`).
pub fn build_cloud_armor_rule(
    priority: i64,
    suffix: &str,
    index: i64,
    values: &[String],
    attribute: &str,
) -> Value {
    let ranges: Vec<String> = values
        .iter()
        .filter_map(|v| to_cloud_armor_range(v))
        .collect();
    let match_obj = if attribute == "origin.ip" {
        json!({ "versionedExpr": "SRC_IPS_V1", "config": { "srcIpRanges": ranges } })
    } else {
        let expr = ranges
            .iter()
            .map(|r| format!("inIpRange(origin.user_ip, '{r}')"))
            .collect::<Vec<_>>()
            .join(" || ");
        json!({ "expr": { "expression": expr } })
    };
    json!({
        "priority": priority,
        "description": cloud_armor_rule_description(suffix, index),
        "action": CLOUD_ARMOR_BLOCK_ACTION,
        "preview": false,
        "match": match_obj,
    })
}

/// Parsed Cloud Armor rule (`CloudArmorRuleRead`).
#[derive(Debug, Clone)]
pub struct CloudArmorRuleRead {
    /// Priority.
    pub priority: Option<i64>,
    /// Description.
    pub description: String,
    /// Action string.
    pub action: String,
    /// Preview flag.
    pub is_preview: bool,
    /// Whether action starts with `"deny"`.
    pub is_deny: bool,
    /// Matched IP attribute (`origin.ip` or `origin.user_ip`), or `None` if not a plain address list.
    pub attribute: Option<String>,
    /// Canonical addresses matched.
    pub values: Vec<String>,
    /// Raw CEL expression.
    pub expression: String,
}

fn parse_in_ip_range_term(term: &str) -> Option<(&str, &str)> {
    let inner = term.trim().strip_prefix("inIpRange(")?.strip_suffix(')')?;
    let (left, right) = inner.split_once(',')?;
    let attr = left.trim();
    if attr != "origin.ip" && attr != "origin.user_ip" {
        return None;
    }
    let quoted = right.trim().strip_prefix('\'')?.strip_suffix('\'')?;
    if quoted.contains('\'') || quoted.is_empty() {
        return None;
    }
    Some((attr, quoted))
}

/// Parses a Cloud Armor rule JSON (`readCloudArmorRule`).
pub fn read_cloud_armor_rule(rule: &Value) -> CloudArmorRuleRead {
    let m = rule.get("match").and_then(Value::as_object);
    let action = rule
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let expression = m
        .and_then(|m| m.get("expr"))
        .and_then(|e| e.get("expression"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut values = Vec::new();
    let mut attribute: Option<String> = None;

    if m.and_then(|m| m.get("versionedExpr"))
        .and_then(Value::as_str)
        == Some("SRC_IPS_V1")
    {
        attribute = Some("origin.ip".to_string());
        if let Some(ranges) = m
            .and_then(|m| m.get("config"))
            .and_then(|c| c.get("srcIpRanges"))
            .and_then(Value::as_array)
        {
            for range in ranges {
                if let Some(read) = range.as_str().and_then(read_value) {
                    values.push(read.value);
                } else {
                    attribute = None;
                }
            }
        }
    } else if !expression.is_empty() {
        for term in expression.split("||") {
            let parsed = parse_in_ip_range_term(term);
            let read = parsed.and_then(|(_, r)| read_value(r));
            match (parsed, read) {
                (Some((attr, _)), Some(read)) if attribute.as_deref().is_none_or(|a| a == attr) => {
                    attribute = Some(attr.to_string());
                    values.push(read.value);
                }
                _ => {
                    attribute = None;
                    values.clear();
                    break;
                }
            }
        }
    }

    CloudArmorRuleRead {
        priority: rule.get("priority").and_then(Value::as_i64),
        description: rule
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        is_deny: action.starts_with("deny"),
        action,
        is_preview: rule.get("preview").and_then(Value::as_bool) == Some(true),
        attribute,
        values,
        expression,
    }
}

/// First customer rule priority that allows/passes requests (`getCloudArmorPassPriority`).
pub fn cloud_armor_pass_priority(rules: &[Value]) -> Option<i64> {
    rules
        .iter()
        .filter(|rule| {
            let desc = rule
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let action = rule
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            !is_any_oneuptime_cloud_armor_rule(desc)
                && matches!(
                    action,
                    "allow" | "throttle" | "rate_based_ban" | "fairshare"
                )
        })
        .filter_map(|r| r.get("priority").and_then(Value::as_i64))
        .min()
}

/// Whether a GCP project's Cloud Armor tier is Enterprise (`isCloudArmorEnterpriseTier`).
pub fn is_cloud_armor_enterprise_tier(tier: &str) -> bool {
    matches!(tier, "CA_ENTERPRISE_PAYGO" | "CA_ENTERPRISE_ANNUAL")
}

/// Chooses address groups vs rules mode (`chooseCloudArmorMode`).
pub fn choose_cloud_armor_mode(
    tier: &str,
    policy_type: &str,
    region: Option<&str>,
) -> CloudArmorMode {
    if is_cloud_armor_enterprise_tier(tier) && policy_type == "CLOUD_ARMOR" && region.is_none() {
        CloudArmorMode::AddressGroups
    } else {
        CloudArmorMode::Rules
    }
}

/// Required IAM permissions for a Cloud Armor policy (`getCloudArmorRequiredPermissions`).
pub fn cloud_armor_required_permissions(
    region: Option<&str>,
    mode: Option<CloudArmorMode>,
) -> Vec<&'static str> {
    let mut perms = if region.is_none() {
        vec![
            "compute.securityPolicies.get",
            "compute.securityPolicies.update",
            "compute.globalOperations.get",
        ]
    } else {
        vec![
            "compute.regionSecurityPolicies.get",
            "compute.regionSecurityPolicies.update",
            "compute.regionOperations.get",
        ]
    };
    perms.push("compute.projects.get");
    if mode == Some(CloudArmorMode::AddressGroups) {
        perms.extend([
            "networksecurity.addressGroups.get",
            "networksecurity.addressGroups.create",
            "networksecurity.addressGroups.update",
            "networksecurity.addressGroups.use",
            "networksecurity.operations.get",
        ]);
    }
    perms
}

/// GCP Cloud Shell command granting Cloud Armor blocklist role on the policy's project
/// (`getCloudArmorPolicyAccessCommand`).
pub fn cloud_armor_policy_access_command(
    service_account_email: &str,
    policy: &CloudArmorPolicyRef,
) -> String {
    let project = &policy.project;
    let permissions = GCP_CLOUD_ARMOR_BLOCKLIST_PERMISSIONS.join(",");
    let title = "OneUptime Cloud Armor Blocklist";
    let desc = "OneUptime: keep its own rules and address groups in the Cloud Armor policies it enforces your blocklist in.";
    [
        format!("gcloud iam roles create {GCP_CLOUD_ARMOR_BLOCKLIST_ROLE_ID} --project \"{project}\" --title \"{title}\" --description \"{desc}\" --permissions {permissions} --stage GA --quiet > /dev/null 2>&1 || gcloud iam roles update {GCP_CLOUD_ARMOR_BLOCKLIST_ROLE_ID} --project \"{project}\" --permissions {permissions} --quiet > /dev/null"),
        format!("gcloud projects add-iam-policy-binding \"{project}\" --member \"serviceAccount:{service_account_email}\" --role projects/{project}/roles/{GCP_CLOUD_ARMOR_BLOCKLIST_ROLE_ID} --condition=None > /dev/null"),
    ]
    .join("\n")
}

/// Reads `advancedOptionsConfig.userIpRequestHeaders` from a Cloud Armor policy JSON.
pub fn read_cloud_armor_user_ip_headers(policy: &Value) -> Vec<String> {
    policy
        .get("advancedOptionsConfig")
        .and_then(|c| c.get("userIpRequestHeaders"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Recorded Cloud Armor rule stored in `ruleDetails` (`CloudArmorRecordedRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudArmorRecordedRule {
    /// Slot index.
    pub index: i64,
    /// Rule priority.
    pub priority: i64,
    /// Values written to the rule.
    pub values: Vec<String>,
}

/// Cloud Armor rule drift kind (`CloudArmorRuleDrift`).
pub type CloudArmorRuleDrift = AzureWafRuleDrift;

/// Persisted Cloud Armor policy details in `SecurityBlockCloudWaf.ruleDetails`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudArmorRuleDetails {
    /// Address groups or rules mode.
    pub mode: CloudArmorMode,
    /// Policy type (`CLOUD_ARMOR` or `CLOUD_ARMOR_EDGE`).
    pub policy_type: String,
    /// Address attribute (`origin.ip` or `origin.user_ip`).
    pub attribute: String,
    /// Rules written in rules mode.
    pub rules: Vec<CloudArmorRecordedRule>,
    /// Priority of the single rule in address groups mode.
    pub group_rule_priority: Option<i64>,
    /// Shared address group names in address groups mode.
    pub groups: Option<CloudArmorGroupNames>,
    /// Next rule index.
    pub next_index: i64,
    /// Drifted rules: `(priority, index, drift)`.
    pub drift: Vec<(i64, i64, CloudArmorRuleDrift)>,
    /// Free priorities.
    pub free_priorities: Vec<i64>,
    /// Waiting for a free priority.
    pub is_waiting_for_priority: bool,
    /// Policy's `userIpRequestHeaders`.
    pub user_ip_headers: Vec<String>,
    /// Project's Cloud Armor tier.
    pub tier: String,
}

impl CloudArmorRuleDetails {
    /// Parses stored JSON (`readCloudArmorRuleDetails`).
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let mode = match obj.get("mode").and_then(Value::as_str) {
            Some("addressGroups") => CloudArmorMode::AddressGroups,
            Some("rules") => CloudArmorMode::Rules,
            _ => return None,
        };
        let rules = obj
            .get("rules")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| {
                        let r = entry.as_object()?;
                        Some(CloudArmorRecordedRule {
                            index: r.get("index")?.as_i64()?,
                            priority: r.get("priority")?.as_i64()?,
                            values: r
                                .get("values")
                                .and_then(Value::as_array)
                                .map(|vs| {
                                    vs.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .collect()
                                })
                                .unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let drift = obj
            .get("drift")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|entry| {
                        let d = entry.as_object()?;
                        Some((
                            d.get("priority")?.as_i64()?,
                            d.get("index")?.as_i64()?,
                            CloudArmorRuleDrift::parse(d.get("drift")?.as_str()?)?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let groups = obj.get("groups").and_then(Value::as_object).and_then(|g| {
            let v4 = g.get("ipv4").and_then(Value::as_str)?.trim();
            let v6 = g.get("ipv6").and_then(Value::as_str)?.trim();
            (!v4.is_empty() && !v6.is_empty()).then(|| CloudArmorGroupNames {
                ipv4: v4.to_string(),
                ipv6: v6.to_string(),
            })
        });
        Some(Self {
            mode,
            policy_type: obj
                .get("policyType")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("CLOUD_ARMOR")
                .to_string(),
            attribute: if obj.get("attribute").and_then(Value::as_str) == Some("origin.user_ip") {
                "origin.user_ip".to_string()
            } else {
                "origin.ip".to_string()
            },
            rules,
            group_rule_priority: obj.get("groupRulePriority").and_then(Value::as_i64),
            groups,
            next_index: obj.get("nextIndex").and_then(Value::as_i64).unwrap_or(1),
            drift,
            free_priorities: obj
                .get("freePriorities")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default(),
            is_waiting_for_priority: obj
                .get("isWaitingForPriority")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            user_ip_headers: obj
                .get("userIpHeaders")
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
            tier: obj
                .get("tier")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        })
    }

    /// Serializes to JSON (`toCloudArmorRuleDetailsJson`).
    pub fn to_json(&self) -> Value {
        json!({
            "mode": self.mode.as_str(),
            "policyType": self.policy_type,
            "attribute": self.attribute,
            "rules": self.rules.iter().map(|r| json!({
                "index": r.index,
                "priority": r.priority,
                "values": r.values,
            })).collect::<Vec<_>>(),
            "groupRulePriority": self.group_rule_priority,
            "groups": self.groups.as_ref().map(|g| json!({
                "ipv4": g.ipv4,
                "ipv6": g.ipv6,
            })),
            "nextIndex": self.next_index,
            "drift": self.drift.iter().map(|(p, i, d)| json!({
                "priority": p,
                "index": i,
                "drift": d.as_str(),
            })).collect::<Vec<_>>(),
            "freePriorities": self.free_priorities,
            "isWaitingForPriority": self.is_waiting_for_priority,
            "userIpHeaders": self.user_ip_headers,
            "tier": self.tier,
        })
    }
}

/// Compares two address lists independent of order (`isSameAzureWafValues` / `isSameCloudArmorValues`).
pub fn same_waf_values(a: &[String], b: &[String]) -> bool {
    let mut left: Vec<String> = a.iter().map(|v| value_key(v)).collect();
    let mut right: Vec<String> = b.iter().map(|v| value_key(v)).collect();
    left.sort();
    right.sort();
    left == right
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_fills_values_numbers_and_nested_parts() {
        let inner = cloud_waf_reason(
            cloud_waf_reasons::FULL,
            [("policy", "prod-waf")],
            [("addresses", 5400.0)],
        );
        let framed = SecurityBlockReason::frame(reason_frames::NOT_APPLIED, Some(inner));
        let Some(framed) = framed else {
            return;
        };
        assert_eq!(
            framed.fill_english(),
            "Not applied: prod-waf is full: OneUptime's rules there hold 5,400 addresses, the most it keeps in one policy."
        );
        let roundtrip = SecurityBlockReason::from_json(&framed.to_json());
        assert_eq!(roundtrip, Some(framed));
    }

    #[test]
    fn slot_planner_fills_existing_then_allocates_new_and_empties_removed() {
        let slots = vec![CloudWafValueSlot {
            index: 1,
            priority: 1,
            values: vec!["1.1.1.1".to_string(), "2.2.2.2".to_string()],
            is_frozen: false,
        }];
        let plan = plan_slots(
            &slots,
            &["3.3.3.3".to_string(), "4.4.4.4".to_string()],
            &["1.1.1.1".to_string()],
            2,
            2,
            &[2, 3],
            Some(1),
        );
        assert!(plan.is_changed);
        assert_eq!(plan.slots.len(), 2);
        assert_eq!(plan.slots[0].values, vec!["2.2.2.2", "3.3.3.3"]);
        assert_eq!(plan.slots[1].priority, 2);
        assert_eq!(plan.slots[1].values, vec!["4.4.4.4"]);
        assert!(plan.added.iter().all(|a| a.is_done));
    }

    #[test]
    fn azure_wildcard_permission_matching_handles_actions_and_not_actions() {
        let perms = vec![(
            vec!["Microsoft.Network/*".to_string()],
            vec!["Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/write".to_string()],
        )];
        assert!(is_azure_action_permitted(
            "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/read",
            &perms
        ));
        assert!(!is_azure_action_permitted(
            "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/write",
            &perms
        ));
    }

    #[test]
    fn cloud_armor_rule_reader_parses_basic_and_user_ip_expressions() {
        let basic = build_cloud_armor_rule(
            10,
            "1a2b3c4d",
            1,
            &["203.0.113.7".to_string(), "203.0.114.0/24".to_string()],
            "origin.ip",
        );
        let parsed = read_cloud_armor_rule(&basic);
        assert_eq!(parsed.attribute.as_deref(), Some("origin.ip"));
        assert_eq!(parsed.values, vec!["203.0.113.7", "203.0.114.0/24"]);
        assert_eq!(
            read_cloud_armor_rule_index(&parsed.description, "1a2b3c4d"),
            Some(1)
        );

        let user_ip = build_cloud_armor_rule(
            11,
            "1a2b3c4d",
            2,
            &["203.0.113.8".to_string()],
            "origin.user_ip",
        );
        let parsed_user = read_cloud_armor_rule(&user_ip);
        assert_eq!(parsed_user.attribute.as_deref(), Some("origin.user_ip"));
        assert_eq!(parsed_user.values, vec!["203.0.113.8"]);
    }
}
