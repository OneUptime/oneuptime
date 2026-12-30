//! Azure WAF policy types, rule builders, analyzers, and permission checks.

use super::*;
use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block_rules::read_value;
use ou_security::log_parsers::js::js_trim;
use serde_json::{json, Value};
use std::collections::HashSet;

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

pub(super) fn is_word_with(text: &str, extra: &[char]) -> bool {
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

pub(super) fn unique_waf_values(values: Vec<String>) -> Vec<String> {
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

fn read_azure_waf_policy_facts(kind: AzureWafPolicyKind, policy: &Value) -> AzureWafPolicyFacts {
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
    AzureWafPolicyFacts {
        custom_rules,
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
    }
}

fn classify_azure_waf_own_rule(
    is_gateway: bool,
    rule: &Value,
    name: &str,
    index: i64,
    priority: i64,
    expected_variable: &str,
    last_var: &str,
) -> AzureWafOwnRule {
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
    AzureWafOwnRule {
        index,
        name: name.to_string(),
        priority,
        state,
        values: unique_waf_values(values),
        json: rule.clone(),
    }
}

/// Analyzes an Azure WAF policy JSON (`analyzeAzureWafPolicy`).
pub fn analyze_azure_waf_policy(
    kind: AzureWafPolicyKind,
    policy: &Value,
    suffix: &str,
    expected_variable: &str,
    details: Option<&AzureWafRuleDetails>,
) -> AzureWafPolicyAnalysis {
    let is_gateway = kind == AzureWafPolicyKind::ApplicationGateway;
    let facts = read_azure_waf_policy_facts(kind, policy);
    let last_var = details.map(|d| d.match_variable.as_str()).unwrap_or("");
    let mut own = Vec::new();
    let mut others = Vec::new();
    for rule in &facts.custom_rules {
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
        own.push(classify_azure_waf_own_rule(
            is_gateway,
            rule,
            name,
            index,
            priority,
            expected_variable,
            last_var,
        ));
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
    let used_priorities: Vec<i64> = facts
        .custom_rules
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

pub(super) fn wildcard_match(pattern: &str, text: &str) -> bool {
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
