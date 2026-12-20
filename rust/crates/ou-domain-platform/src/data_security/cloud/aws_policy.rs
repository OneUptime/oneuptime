//! The grammar of an AWS policy, as Data Security reads it (Node's
//! `Server/Utils/DataSecurity/Cloud/Aws/AwsPolicyGrammar.ts` at `9d77202ce4e`).
//!
//! Reads IAM wildcards (`*` and `?`, case-insensitive) without regular expressions so
//! customer-authored policy patterns cannot trigger catastrophic backtracking.

use super::super::jobs::is_aws_account_id;
use super::principal_type;
use serde_json::{Map, Value};

/// Condition keys that hold a grant to `"*"` to known callers — an organization, an account,
/// a network, an endpoint — so AWS does not count it public (S3's public policy rules).
pub const RESTRICTING_CONDITION_KEYS: &[&str] = &[
    "aws:sourceip",
    "aws:sourcevpc",
    "aws:sourcevpce",
    "aws:sourcevpcarn",
    "aws:sourcearn",
    "aws:sourceaccount",
    "aws:sourceowner",
    "aws:sourceorgid",
    "aws:sourceorgpaths",
    "aws:principalarn",
    "aws:principalaccount",
    "aws:principalorgid",
    "aws:principalorgpaths",
    "aws:principalservicename",
    "aws:userid",
    "aws:username",
    "aws:vpceaccount",
    "aws:vpceorgid",
    "aws:vpceorgpaths",
    "s3:dataaccesspointarn",
    "s3:dataaccesspointaccount",
];

/// Twelve digits: an AWS account id.
pub fn is_account_id(text: &str) -> bool {
    is_aws_account_id(text)
}

/// A policy value as strings: `"x"`, `["x", "y"]`, numbers and booleans written out.
pub fn policy_values(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let items: Vec<&Value> = match value {
        Value::Array(list) => list.iter().collect(),
        other => vec![other],
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            Value::String(s) => {
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        })
        .collect()
}

/// IAM's wildcards: `"*"` any run of characters, `"?"` one, case ignored.
/// Uses linear backtracking to the last `"*"` with no regular expression.
pub fn wildcard_matches(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let v: Vec<char> = value.to_lowercase().chars().collect();
    let mut pi: usize = 0;
    let mut vi: usize = 0;
    let mut star: Option<usize> = None;
    let mut mark: usize = 0;

    while vi < v.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = vi;
            pi += 1;
        } else if let Some(star_idx) = star {
            pi = star_idx + 1;
            mark += 1;
            vi = mark;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

/// Whether a statement's `Action` (or `NotAction`) covers any of `samples`.
pub fn covers_any(actions: &[String], not_actions: &[String], samples: &[&str]) -> bool {
    if !actions.is_empty() {
        return samples.iter().any(|sample| {
            actions
                .iter()
                .any(|action| wildcard_matches(action, sample))
        });
    }
    if !not_actions.is_empty() {
        return samples.iter().any(|sample| {
            !not_actions
                .iter()
                .any(|action| wildcard_matches(action, sample))
        });
    }
    false
}

/// A value with a wildcard or a policy variable is not a fixed restriction.
pub fn is_fixed_value(value: &str) -> bool {
    !value.contains('*') && !value.contains('?') && !value.contains("${")
}

/// A CIDR wider than `/8` (IPv4) or `/32` (IPv6) lets most of the internet in.
pub fn is_broad_cidr(value: &str) -> bool {
    let Some((_, prefix_str)) = value.split_once('/') else {
        return false;
    };
    let Ok(prefix) = prefix_str.trim().parse::<f64>() else {
        return true;
    };
    if !prefix.is_finite() {
        return true;
    }
    if value.contains(':') {
        prefix < 32.0
    } else {
        prefix < 8.0
    }
}

/// Whether a statement's `Condition` block holds it to known callers.
/// Negated tests, `Null`, `...IfExists`, and `ForAllValues:` restrict nothing.
pub fn has_restricting_condition(conditions: &Map<String, Value>) -> bool {
    for (operator, raw_block) in conditions {
        let op = operator.to_lowercase();
        if op.contains("not")
            || op == "null"
            || op.ends_with("ifexists")
            || op.starts_with("forallvalues:")
        {
            continue;
        }
        let Some(block) = raw_block.as_object() else {
            continue;
        };
        for (key, raw_val) in block {
            let name = key.to_lowercase();
            if !RESTRICTING_CONDITION_KEYS.contains(&name.as_str()) {
                continue;
            }
            let values = policy_values(Some(raw_val));
            if values.is_empty() || !values.iter().all(|v| is_fixed_value(v)) {
                continue;
            }
            if name == "aws:sourceip" && values.iter().any(|v| is_broad_cidr(v)) {
                continue;
            }
            return true;
        }
    }
    false
}

/// Kind of principal parsed from an AWS policy statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyPrincipalKind {
    /// `"*"` or `NotPrincipal`.
    Public,
    /// `"AWS"`.
    Aws,
    /// `"Service"`.
    Service,
    /// `"CanonicalUser"`.
    CanonicalUser,
    /// `"Federated"`.
    Federated,
}

/// A principal named in a policy statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyPrincipal {
    /// Its kind.
    pub kind: PolicyPrincipalKind,
    /// Its raw string value (`"*"`, account id, ARN, service domain, canonical id, etc.).
    pub value: String,
}

/// Reads all principals from a statement (`NotPrincipal` counts as public `"*"`).
pub fn read_principals(statement: &Map<String, Value>) -> Vec<PolicyPrincipal> {
    if statement.contains_key("NotPrincipal") {
        return vec![PolicyPrincipal {
            kind: PolicyPrincipalKind::Public,
            value: "*".to_string(),
        }];
    }
    let Some(principal) = statement.get("Principal") else {
        return Vec::new();
    };
    if principal.as_str() == Some("*") {
        return vec![PolicyPrincipal {
            kind: PolicyPrincipalKind::Public,
            value: "*".to_string(),
        }];
    }
    let Some(named) = principal.as_object() else {
        return Vec::new();
    };
    let mut principals = Vec::new();
    for (key, kind) in [
        ("AWS", PolicyPrincipalKind::Aws),
        ("Service", PolicyPrincipalKind::Service),
        ("CanonicalUser", PolicyPrincipalKind::CanonicalUser),
        ("Federated", PolicyPrincipalKind::Federated),
    ] {
        for value in policy_values(named.get(key)) {
            if value == "*" {
                principals.push(PolicyPrincipal {
                    kind: PolicyPrincipalKind::Public,
                    value,
                });
            } else {
                principals.push(PolicyPrincipal { kind, value });
            }
        }
    }
    principals
}

/// A named policy principal translated into an access entry's principal fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescribedPrincipal {
    /// Raw principal identifier.
    pub principal: String,
    /// Human-readable short name, if any.
    pub principal_name: Option<String>,
    /// Canonical `DataStorePrincipalType` string.
    pub principal_type: &'static str,
    /// Twelve-digit AWS account id when known, else `""`.
    pub account_id: String,
}

/// Translates a named [`PolicyPrincipal`] into [`DescribedPrincipal`].
pub fn describe_principal(principal: &PolicyPrincipal) -> DescribedPrincipal {
    let value = principal.value.as_str();
    if principal.kind == PolicyPrincipalKind::Service {
        return DescribedPrincipal {
            principal: value.to_string(),
            principal_name: None,
            principal_type: principal_type::SERVICE,
            account_id: String::new(),
        };
    }
    if principal.kind == PolicyPrincipalKind::CanonicalUser {
        return DescribedPrincipal {
            principal: value.to_string(),
            principal_name: None,
            principal_type: principal_type::ACCOUNT,
            account_id: String::new(),
        };
    }
    if is_account_id(value) {
        return DescribedPrincipal {
            principal: value.to_string(),
            principal_name: None,
            principal_type: principal_type::ACCOUNT,
            account_id: value.to_string(),
        };
    }
    if !value.starts_with("arn:") {
        return DescribedPrincipal {
            principal: value.to_string(),
            principal_name: None,
            principal_type: if value.starts_with("AIDA") {
                principal_type::USER
            } else {
                principal_type::ROLE
            },
            account_id: String::new(),
        };
    }

    let parts: Vec<&str> = value.split(':').collect();
    let account = parts.get(4).copied().unwrap_or("");
    let resource = if parts.len() > 5 {
        parts[5..].join(":")
    } else {
        String::new()
    };
    let last_name = resource
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(&resource)
        .to_string();

    if !is_account_id(account) {
        return DescribedPrincipal {
            principal: value.to_string(),
            principal_name: Some(last_name),
            principal_type: principal_type::SERVICE,
            account_id: String::new(),
        };
    }
    if resource.starts_with("role/") {
        return DescribedPrincipal {
            principal: value.to_string(),
            principal_name: Some(last_name),
            principal_type: principal_type::ROLE,
            account_id: account.to_string(),
        };
    }
    if resource.starts_with("assumed-role/") {
        let role_name = resource
            .split('/')
            .nth(1)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(last_name);
        return DescribedPrincipal {
            principal: value.to_string(),
            principal_name: Some(role_name),
            principal_type: principal_type::ROLE,
            account_id: account.to_string(),
        };
    }
    if resource.starts_with("user/") || resource.starts_with("federated-user/") {
        return DescribedPrincipal {
            principal: value.to_string(),
            principal_name: Some(last_name),
            principal_type: principal_type::USER,
            account_id: account.to_string(),
        };
    }
    DescribedPrincipal {
        principal: value.to_string(),
        principal_name: Some(account.to_string()),
        principal_type: principal_type::ACCOUNT,
        account_id: account.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wildcard_matching_ignores_case_and_handles_star_and_question() {
        assert!(wildcard_matches("s3:Get*", "S3:GetObject"));
        assert!(wildcard_matches("s3:Get?bject", "s3:GetObject"));
        assert!(!wildcard_matches("s3:Get?bject", "s3:GetObjects"));
        assert!(wildcard_matches("*", "anything"));
        assert!(wildcard_matches("a*b*c", "axxxbyyyc"));
        assert!(!wildcard_matches("a*b*c", "axxxbyyyd"));
    }

    #[test]
    fn restricting_conditions_reject_broad_cidrs_and_negated_ops() {
        let ok = json!({ "StringEquals": { "aws:PrincipalOrgID": "o-abc1234567" } });
        assert!(has_restricting_condition(
            ok.as_object().unwrap_or(&Map::new())
        ));
        let broad = json!({ "IpAddress": { "aws:SourceIp": "0.0.0.0/0" } });
        assert!(!has_restricting_condition(
            broad.as_object().unwrap_or(&Map::new())
        ));
        let narrow = json!({ "IpAddress": { "aws:SourceIp": "203.0.113.0/24" } });
        assert!(has_restricting_condition(
            narrow.as_object().unwrap_or(&Map::new())
        ));
        let negated = json!({ "StringNotEquals": { "aws:PrincipalOrgID": "o-abc" } });
        assert!(!has_restricting_condition(
            negated.as_object().unwrap_or(&Map::new())
        ));
        let if_exists = json!({ "StringEqualsIfExists": { "aws:PrincipalOrgID": "o-abc" } });
        assert!(!has_restricting_condition(
            if_exists.as_object().unwrap_or(&Map::new())
        ));
    }

    #[test]
    fn describes_role_assumed_role_user_service_and_account_principals() {
        let role = describe_principal(&PolicyPrincipal {
            kind: PolicyPrincipalKind::Aws,
            value: "arn:aws:iam::111122223333:role/path/data-reader".to_string(),
        });
        assert_eq!(role.principal_type, principal_type::ROLE);
        assert_eq!(role.principal_name.as_deref(), Some("data-reader"));
        assert_eq!(role.account_id, "111122223333");

        let assumed = describe_principal(&PolicyPrincipal {
            kind: PolicyPrincipalKind::Aws,
            value: "arn:aws:sts::111122223333:assumed-role/data-reader/session-1".to_string(),
        });
        assert_eq!(assumed.principal_type, principal_type::ROLE);
        assert_eq!(assumed.principal_name.as_deref(), Some("data-reader"));

        let root = describe_principal(&PolicyPrincipal {
            kind: PolicyPrincipalKind::Aws,
            value: "arn:aws:iam::111122223333:root".to_string(),
        });
        assert_eq!(root.principal_type, principal_type::ACCOUNT);
        assert_eq!(root.account_id, "111122223333");
    }
}
