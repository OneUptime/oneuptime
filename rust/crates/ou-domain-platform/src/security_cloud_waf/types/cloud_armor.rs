//! Google Cloud Armor policy types, rule builders, and analyzers.

use super::*;
use crate::security_data_hooks::security_block_rules::read_value;
use ou_security::log_parsers::js::js_trim;
use serde_json::{json, Value};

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

pub(super) fn is_gcp_project(p: &str) -> bool {
    let b = p.as_bytes();
    (6..=30).contains(&b.len())
        && b.first().is_some_and(u8::is_ascii_lowercase)
        && b.last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

pub(super) fn is_gcp_name(n: &str) -> bool {
    let b = n.as_bytes();
    (1..=63).contains(&b.len())
        && b.first().is_some_and(u8::is_ascii_lowercase)
        && b.last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

pub(super) fn is_gcp_region(r: &str) -> bool {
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

pub(super) fn is_hex8(s: &str) -> bool {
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
    let Some(suffix) = rest.get(..8) else {
        return false;
    };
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

pub(super) fn parse_in_ip_range_term(term: &str) -> Option<(&str, &str)> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_cloud_armor_user_ip_headers_trims_and_filters_blanks() {
        assert!(read_cloud_armor_user_ip_headers(&json!({})).is_empty());
        let policy = json!({
            "advancedOptionsConfig": {
                "userIpRequestHeaders": [" X-Forwarded-For ", "", "   ", 42, "CF-Connecting-IP"]
            }
        });
        assert_eq!(
            read_cloud_armor_user_ip_headers(&policy),
            vec![
                "X-Forwarded-For".to_string(),
                "CF-Connecting-IP".to_string()
            ]
        );
    }
}
