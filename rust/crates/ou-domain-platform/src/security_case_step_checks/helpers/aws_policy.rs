//! AWS trust policy and federated identity provider analysis.

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

// ============================================================================
// 3. AwsTrustPolicy (`AwsTrustPolicy.ts`)
// ============================================================================

/// Every AWS account (`AWS_EVERY_ACCOUNT`).
pub const AWS_EVERY_ACCOUNT: &str = "*";

/// AWS STS audience carried by every token (`AWS_STS_AUDIENCE`).
pub(super) const AWS_STS_AUDIENCE: &str = "sts.amazonaws.com";

/// Kind of AWS federated identity provider (`AwsIdentityProviderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AwsIdentityProviderKind {
    /// An OIDC provider in IAM, or one built into AWS.
    Oidc,
    /// A SAML provider in IAM.
    Saml,
}

/// How far a federated identity provider lets tokens in (`AwsIdentityProviderReach`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AwsIdentityProviderReach {
    /// Only tokens whose claim matches the values named.
    Limited,
    /// Shared provider without its tenancy claim held: any organization.
    AnyOrganization,
    /// Own OIDC provider without `sub` or non-STS `aud` held: anyone.
    Anyone,
    /// SAML provider: whomever it signs in as the role.
    SignedIn,
}

/// An identity provider trusted by an AWS IAM role's trust policy (`AwsTrustedIdentityProvider`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwsTrustedIdentityProvider {
    /// Provider ARN or built-in host as written in the policy.
    pub principal: String,
    /// Human-readable URL or SAML provider name.
    pub name: String,
    /// OIDC or SAML.
    pub kind: AwsIdentityProviderKind,
    /// How far it lets people in.
    pub reach: AwsIdentityProviderReach,
    /// Token claim that says who (`sub`, `aud`, `app_id`), or `""` for SAML.
    pub claim: String,
    /// Held claim values (empty unless `Limited`).
    pub values: Vec<String>,
}

/// Shared OIDC providers and their tenancy claims (`AWS_SHARED_IDENTITY_PROVIDERS`).
pub const AWS_SHARED_IDENTITY_PROVIDERS: &[(&str, &[&str])] = &[
    ("cognito-identity.amazonaws.com", &["aud"]),
    ("accounts.google.com", &["aud"]),
    ("graph.facebook.com", &["app_id"]),
    ("www.amazon.com", &["app_id"]),
    (
        "sts.windows.net/33e01921-4d64-4f8c-a055-5bdaffd5e33d",
        &["sts:RoleSessionName"],
    ),
    ("agent.buildkite.com", &["sub"]),
    ("oidc.codefresh.io", &["sub"]),
    ("studio.datachain.ai/api", &["sub"]),
    (
        "token.actions.githubusercontent.com",
        &["sub", "job_workflow_ref"],
    ),
    (
        "oidc-configuration.audit-log.githubusercontent.com",
        &["sub"],
    ),
    ("vstoken.actions.githubusercontent.com", &["sub"]),
    ("gitlab.com", &["sub"]),
    (
        "rh-oidc.s3.us-east-1.amazonaws.com/22ejnvnnturfmt6km08idd0nt4hekbn7",
        &["sub"],
    ),
    (
        "rh-oidc.s3.us-east-1.amazonaws.com/23e3sd27sju1hoou6ohfs68vbno607tr",
        &["sub"],
    ),
    (
        "rh-oidc.s3.us-east-1.amazonaws.com/23ne21h005qjl3n33d8dui5dlrmv2tmg",
        &["sub"],
    ),
    (
        "rh-oidc.s3.us-east-1.amazonaws.com/24jrf12m5dj7ljlfb4ta2frhrcoadm26",
        &["sub"],
    ),
    (
        "oidc.op1.openshiftapps.com/2f785sojlpb85i7402pk3qogugim5nfb",
        &["sub"],
    ),
    (
        "oidc.op1.openshiftapps.com/2c51blsaqa9gkjt0o9rt11mle8mmropu",
        &["sub"],
    ),
    ("api.pulumi.com/oidc", &["aud"]),
    ("sandboxes.cloud", &["aud"]),
    ("scalr.io", &["sub"]),
    ("tokens.cloud.shisho.dev", &["sub"]),
    ("app.terraform.io", &["sub"]),
    ("proidc.upbound.io", &["sub"]),
    ("oidc.vercel.com", &["aud"]),
];

pub(super) const OWN_PROVIDER_CLAIMS: &[&str] = &["sub", "aud"];
pub(super) const WHOLE_ORGANIZATION_CLAIMS: &[&str] = &["aud", "app_id", "sts:rolesessionname"];
pub(super) const HOLDING_OPERATORS: &[&str] =
    &["stringequals", "stringequalsignorecase", "stringlike"];

pub(super) fn is_aws_account_id(text: &str) -> bool {
    text.len() == 12 && text.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn parse_aws_principal_arn_account(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("arn:")?;
    let (partition, rest) = rest.split_once(':')?;
    if partition.is_empty()
        || !partition
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        return None;
    }
    let (service, rest) = rest.split_once(':')?;
    if service != "iam" && service != "sts" {
        return None;
    }
    let (region, rest) = rest.split_once(':')?;
    if !region.is_empty() {
        return None;
    }
    let (account, _resource) = rest.split_once(':')?;
    is_aws_account_id(account).then_some(account)
}

pub(super) fn parse_aws_root_arn_account(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("arn:")?;
    let (partition, rest) = rest.split_once(':')?;
    if partition.is_empty()
        || !partition
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        return None;
    }
    let rest = rest.strip_prefix("iam::")?;
    let account = rest.strip_suffix(":root")?;
    is_aws_account_id(account).then_some(account)
}

pub(super) fn parse_policy_json(text: &str) -> Option<Map<String, Value>> {
    let parsed: Value = serde_json::from_str(text).ok()?;
    let obj = parsed.as_object()?;
    if obj.contains_key("Statement") {
        Some(obj.clone())
    } else {
        None
    }
}

/// Parses an AWS IAM policy document (raw JSON or URL-encoded as IAM `GetRole` returns;
/// `readAwsPolicyDocument`).
pub fn read_aws_policy_document(text: Option<&str>) -> Option<Map<String, Value>> {
    let trimmed = text.unwrap_or("").trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{') {
        return parse_policy_json(trimmed);
    }
    for candidate in [trimmed.to_string(), trimmed.replace('+', " ")] {
        if let Ok(decoded) = percent_decode_str(&candidate).decode_utf8() {
            if let Some(policy) = parse_policy_json(&decoded) {
                return Some(policy);
            }
        }
    }
    None
}

pub(super) fn policy_statements(policy: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    match policy.get("Statement") {
        Some(Value::Array(arr)) => arr.iter().filter_map(Value::as_object).collect(),
        Some(Value::Object(obj)) => vec![obj],
        _ => Vec::new(),
    }
}

pub(super) fn value_as_strings(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let slice: Vec<&Value> = match value {
        Value::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    slice
        .into_iter()
        .filter_map(|item| match item {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        })
        .collect()
}

/// Account id named by an IAM trust policy principal, `"*"` for every account, or `""`
/// (`readAwsPrincipalAccount`).
pub fn read_aws_principal_account(principal: &str) -> String {
    let text = principal.trim();
    if text == AWS_EVERY_ACCOUNT {
        return AWS_EVERY_ACCOUNT.to_string();
    }
    if is_aws_account_id(text) {
        return text.to_string();
    }
    parse_aws_principal_arn_account(text)
        .unwrap_or("")
        .to_string()
}

/// Outside AWS accounts trusted by `policy` (excluding `account_id`), in policy order, each once
/// (`getAwsTrustedOutsideAccounts`).
pub fn get_aws_trusted_outside_accounts(
    policy: &Map<String, Value>,
    account_id: &str,
) -> Vec<String> {
    let mut accounts: Vec<String> = Vec::new();
    for statement in policy_statements(policy) {
        let effect = statement
            .get("Effect")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !effect.eq_ignore_ascii_case("allow") {
            continue;
        }
        let named: Vec<String> = match statement.get("Principal") {
            Some(Value::String(s)) if s == AWS_EVERY_ACCOUNT => {
                vec![AWS_EVERY_ACCOUNT.to_string()]
            }
            Some(Value::Object(obj)) => value_as_strings(obj.get("AWS")),
            _ => Vec::new(),
        };
        for value in named {
            let account = read_aws_principal_account(&value);
            if !account.is_empty() && account != account_id && !accounts.contains(&account) {
                accounts.push(account);
            }
        }
    }
    accounts
}

pub(super) fn read_provider_url(text: &str) -> String {
    let trimmed = text.trim();
    let without_scheme = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else {
        trimmed
    };
    without_scheme.trim_end_matches('/').to_string()
}

/// Parses an AWS Federated principal into `(kind, display_name, lower_url)`
/// (`readAwsFederatedPrincipal`).
pub fn read_aws_federated_principal(principal: &str) -> (AwsIdentityProviderKind, String, String) {
    let trimmed = principal.trim();
    if let Some(rest) = trimmed.strip_prefix("arn:") {
        let parts: Vec<&str> = rest.splitn(5, ':').collect();
        if parts.len() == 5
            && !parts[0].is_empty()
            && parts[0]
                .bytes()
                .all(|b| b.is_ascii_alphabetic() || b == b'-')
            && parts[1].eq_ignore_ascii_case("iam")
            && parts[2].is_empty()
            && is_aws_account_id(parts[3])
        {
            if let Some((provider_type, tail)) = parts[4].split_once('/') {
                if !tail.is_empty() {
                    if provider_type.eq_ignore_ascii_case("saml-provider") {
                        return (
                            AwsIdentityProviderKind::Saml,
                            tail.to_string(),
                            String::new(),
                        );
                    }
                    if provider_type.eq_ignore_ascii_case("oidc-provider") {
                        let name = read_provider_url(tail);
                        let url = name.to_lowercase();
                        return (AwsIdentityProviderKind::Oidc, name, url);
                    }
                }
            }
        }
    }
    let name = read_provider_url(trimmed);
    let url = name.to_lowercase();
    (AwsIdentityProviderKind::Oidc, name, url)
}

pub(super) fn is_only_wildcards(value: &str) -> bool {
    value.trim().bytes().all(|b| b == b'*' || b == b'?')
}

pub(super) fn has_wildcard(value: &str) -> bool {
    value.bytes().any(|b| b == b'*' || b == b'?')
}

pub(super) fn read_organization(value: &str) -> &str {
    let text = value.trim();
    if let Some(colon) = text.find(':') {
        let rest = &text[colon + 1..];
        let end = rest.find(['/', ':']).unwrap_or(rest.len());
        &rest[..end]
    } else {
        let end = text.find('/').unwrap_or(text.len());
        &text[..end]
    }
}

pub(super) fn is_loose_value(value: &str, is_like: bool, claim: &str, is_shared: bool) -> bool {
    let value = value.trim();
    let claim_lower = claim.to_lowercase();
    if !is_shared && claim_lower == "aud" && value == AWS_STS_AUDIENCE {
        return true;
    }
    if !is_like {
        return false;
    }
    if is_only_wildcards(value) {
        return true;
    }
    if !is_shared {
        return false;
    }
    if WHOLE_ORGANIZATION_CLAIMS.contains(&claim_lower.as_str()) {
        return has_wildcard(value);
    }
    let org = read_organization(value);
    org.is_empty() || has_wildcard(org)
}

pub(super) fn read_condition_operator(operator: &str) -> String {
    let lowered = operator.trim().to_lowercase();
    let stripped = lowered
        .strip_prefix("foranyvalue:")
        .or_else(|| lowered.strip_prefix("forallvalues:"))
        .unwrap_or(&lowered);
    stripped
        .strip_suffix("ifexists")
        .unwrap_or(stripped)
        .to_string()
}

pub(super) fn read_held_values(
    condition: Option<&Value>,
    target_key: &str,
    claim: &str,
    is_shared: bool,
) -> Option<Vec<String>> {
    let cond = condition.and_then(Value::as_object)?;
    let mut held: Option<Vec<String>> = None;
    for (operator, keys_val) in cond {
        let op = read_condition_operator(operator);
        if !HOLDING_OPERATORS.contains(&op.as_str()) {
            continue;
        }
        let Some(keys) = keys_val.as_object() else {
            continue;
        };
        for (key, raw_vals) in keys {
            if key.trim().to_lowercase() != target_key {
                continue;
            }
            let values = value_as_strings(Some(raw_vals));
            let is_holding = !values.is_empty()
                && !values
                    .iter()
                    .any(|v| is_loose_value(v, op == "stringlike", claim, is_shared));
            if is_holding {
                held.get_or_insert_with(Vec::new).extend(values);
            }
        }
    }
    held
}

pub(super) fn dedup_preserve_order(items: Vec<String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

pub(super) fn read_provider_reach(
    principal: &str,
    kind: AwsIdentityProviderKind,
    name: String,
    url: &str,
    condition: Option<&Value>,
) -> AwsTrustedIdentityProvider {
    if kind == AwsIdentityProviderKind::Saml {
        return AwsTrustedIdentityProvider {
            principal: principal.to_string(),
            name,
            kind,
            reach: AwsIdentityProviderReach::SignedIn,
            claim: String::new(),
            values: Vec::new(),
        };
    }
    let shared = AWS_SHARED_IDENTITY_PROVIDERS
        .iter()
        .find(|(u, _)| *u == url)
        .map(|(_, claims)| *claims);
    let claims = shared.unwrap_or(OWN_PROVIDER_CLAIMS);
    for &claim in claims {
        let key = if claim.contains(':') {
            claim.to_lowercase()
        } else {
            format!("{url}:{}", claim.to_lowercase())
        };
        if let Some(values) = read_held_values(condition, &key, claim, shared.is_some()) {
            return AwsTrustedIdentityProvider {
                principal: principal.to_string(),
                name,
                kind,
                reach: AwsIdentityProviderReach::Limited,
                claim: claim.to_string(),
                values: dedup_preserve_order(values),
            };
        }
    }
    AwsTrustedIdentityProvider {
        principal: principal.to_string(),
        name,
        kind,
        reach: if shared.is_some() {
            AwsIdentityProviderReach::AnyOrganization
        } else {
            AwsIdentityProviderReach::Anyone
        },
        claim: claims.first().copied().unwrap_or("").to_string(),
        values: Vec::new(),
    }
}

/// Stable comparison key for an identity provider (`getAwsIdentityProviderId`).
pub fn get_aws_identity_provider_id(kind: AwsIdentityProviderKind, name: &str) -> String {
    let k = match kind {
        AwsIdentityProviderKind::Oidc => "Oidc",
        AwsIdentityProviderKind::Saml => "Saml",
    };
    format!("{k}:{}", name.to_lowercase())
}

pub(super) fn loosest_reach(
    left: AwsTrustedIdentityProvider,
    right: AwsTrustedIdentityProvider,
) -> AwsTrustedIdentityProvider {
    if right.reach != AwsIdentityProviderReach::Limited {
        return if left.reach == AwsIdentityProviderReach::Limited {
            right
        } else {
            left
        };
    }
    if left.reach != AwsIdentityProviderReach::Limited {
        return left;
    }
    if left.claim == right.claim {
        let mut values = left.values;
        values.extend(right.values);
        AwsTrustedIdentityProvider {
            values: dedup_preserve_order(values),
            ..left
        }
    } else {
        left
    }
}

/// Federated identity providers trusted by `policy`, each once, in policy order
/// (`getAwsTrustedIdentityProviders`).
pub fn get_aws_trusted_identity_providers(
    policy: &Map<String, Value>,
) -> Vec<AwsTrustedIdentityProvider> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, AwsTrustedIdentityProvider> = HashMap::new();

    for statement in policy_statements(policy) {
        let effect = statement
            .get("Effect")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !effect.eq_ignore_ascii_case("allow") {
            continue;
        }
        let federated = match statement.get("Principal") {
            Some(Value::Object(obj)) => value_as_strings(obj.get("Federated")),
            _ => Vec::new(),
        };
        for named in federated {
            if named.is_empty() {
                continue;
            }
            let (kind, name, url) = read_aws_federated_principal(&named);
            let id = get_aws_identity_provider_id(kind, &name);
            let found = read_provider_reach(&named, kind, name, &url, statement.get("Condition"));
            if let Some(existing) = map.remove(&id) {
                map.insert(id, loosest_reach(existing, found));
            } else {
                order.push(id.clone());
                map.insert(id, found);
            }
        }
    }

    order.into_iter().filter_map(|id| map.remove(&id)).collect()
}

/// Whether a provider lets in anyone (`isAwsIdentityProviderOpen`).
pub const fn is_aws_identity_provider_open(reach: AwsIdentityProviderReach) -> bool {
    matches!(
        reach,
        AwsIdentityProviderReach::AnyOrganization | AwsIdentityProviderReach::Anyone
    )
}

pub(super) fn sorted_unique_strings(values: Vec<String>) -> Vec<Value> {
    let set: BTreeSet<String> = values.into_iter().collect();
    set.into_iter().map(Value::String).collect()
}

pub(super) fn sorted_json(value: Option<&Value>) -> Value {
    match value {
        None => Value::Null,
        Some(Value::Array(arr)) => Value::Array(arr.iter().map(|v| sorted_json(Some(v))).collect()),
        Some(Value::Object(obj)) => {
            let mut keys: Vec<&String> = obj.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                sorted.insert(key.clone(), sorted_json(obj.get(key)));
            }
            Value::Object(sorted)
        }
        Some(other) => other.clone(),
    }
}

pub(super) fn canonical_principal(value: Option<&Value>) -> Value {
    if value.and_then(Value::as_str) == Some(AWS_EVERY_ACCOUNT) {
        let mut map = Map::new();
        map.insert(
            "AWS".to_string(),
            Value::Array(vec![Value::String(AWS_EVERY_ACCOUNT.to_string())]),
        );
        return Value::Object(map);
    }
    let mut out = Map::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return Value::Object(out);
    };
    let mut types: Vec<&String> = obj.keys().collect();
    types.sort();
    for ty in types {
        let names = value_as_strings(obj.get(ty))
            .into_iter()
            .map(|name| {
                if ty == "AWS" {
                    if let Some(root_acct) = parse_aws_root_arn_account(&name) {
                        return format!("account:{root_acct}");
                    }
                    if is_aws_account_id(&name) {
                        return format!("account:{name}");
                    }
                }
                name
            })
            .collect();
        out.insert(ty.clone(), Value::Array(sorted_unique_strings(names)));
    }
    Value::Object(out)
}

pub(super) fn canonical_condition(value: Option<&Value>) -> Value {
    let mut out = Map::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return Value::Object(out);
    };
    let mut ops: Vec<&String> = obj.keys().collect();
    ops.sort();
    for op in ops {
        let mut by_key = Map::new();
        if let Some(keys_obj) = obj.get(op).and_then(Value::as_object) {
            let mut keys: Vec<&String> = keys_obj.keys().collect();
            keys.sort();
            for key in keys {
                by_key.insert(
                    key.clone(),
                    Value::Array(sorted_unique_strings(value_as_strings(keys_obj.get(key)))),
                );
            }
        }
        out.insert(op.clone(), Value::Object(by_key));
    }
    Value::Object(out)
}

pub(super) fn canonical_statement(statement: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = statement.keys().collect();
    keys.sort();
    let mut read = Map::new();
    for key in keys {
        let val = statement.get(key);
        match key.as_str() {
            "Sid" => {}
            "Action" | "NotAction" => {
                let lowered = value_as_strings(val)
                    .into_iter()
                    .map(|a| a.to_lowercase())
                    .collect();
                read.insert(key.clone(), Value::Array(sorted_unique_strings(lowered)));
            }
            "Resource" | "NotResource" => {
                read.insert(
                    key.clone(),
                    Value::Array(sorted_unique_strings(value_as_strings(val))),
                );
            }
            "Principal" | "NotPrincipal" => {
                read.insert(key.clone(), canonical_principal(val));
            }
            "Condition" => {
                read.insert(key.clone(), canonical_condition(val));
            }
            _ => {
                read.insert(key.clone(), sorted_json(val));
            }
        }
    }
    Value::Object(read).to_string()
}

/// Whether two IAM policies grant the same permissions/trust (`isSameAwsPolicy`).
pub fn is_same_aws_policy(left: &Map<String, Value>, right: &Map<String, Value>) -> bool {
    let canonical = |policy: &Map<String, Value>| -> String {
        let version = policy
            .get("Version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let statements = sorted_unique_strings(
            policy_statements(policy)
                .into_iter()
                .map(canonical_statement)
                .collect(),
        );
        let mut obj = Map::new();
        obj.insert("Version".to_string(), Value::String(version));
        obj.insert("Statement".to_string(), Value::Array(statements));
        Value::Object(obj).to_string()
    };
    canonical(left) == canonical(right)
}
