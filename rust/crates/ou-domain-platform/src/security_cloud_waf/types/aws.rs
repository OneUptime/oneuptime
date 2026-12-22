//! AWS WAF types, IP-set specs, rule builders, and analyzers.

use super::*;
use crate::security_data_hooks::network_address_block::AddressFamily;
use crate::security_data_hooks::security_block_rules::{read_value, Action};
use ou_security::log_parsers::js::js_trim;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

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

pub(super) fn is_aws_region_text(region: &str) -> bool {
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

pub(super) fn is_lower_uuid(id: &str) -> bool {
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

pub(super) fn aws_rule_action(rule: &Value) -> Option<Action> {
    let action = rule.get("Action")?.as_object()?;
    if action.contains_key("Block") {
        Some(Action::Block)
    } else if action.contains_key("Challenge") {
        Some(Action::Challenge)
    } else {
        None
    }
}

pub(super) fn aws_rule_ip_set_refs(rule: &Value) -> Vec<&Map<String, Value>> {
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

pub(super) fn aws_ref_reads_client_address(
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

pub(super) fn is_aws_waf_rule_current(rule: &Value, wanted: &Value) -> bool {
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
