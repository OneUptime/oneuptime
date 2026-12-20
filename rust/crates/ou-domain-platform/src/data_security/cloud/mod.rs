//! Cloud configuration & access readers for Data Security (`DataSecurity:ReadDueConnections`
//! and `DataSecurity:ReadConnection`), ported from Node's
//! `Server/Utils/DataSecurity/Cloud/{Aws,Azure,Gcp}/*` and `DataSecurityRunner.ts` at
//! `9d77202ce4e`.

pub mod aws_iam;
pub mod aws_policy;
pub mod aws_reader;
pub mod azure_reader;
pub mod gcp_reader;
pub mod runner;

use super::discovery::CloudStoreRead;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// The most warnings a single cloud configuration read keeps (`MAX_WARNINGS`).
pub const MAX_WARNINGS: usize = 50;
/// The most read warnings kept on a single store (`MAX_STORE_WARNINGS`).
pub const MAX_STORE_WARNINGS: usize = 20;
/// Maximum flattened error message length (`MAX_MESSAGE_LENGTH`).
pub const MAX_MESSAGE_LENGTH: usize = 300;
/// Default request budget for a configuration read (`DEFAULT_MAX_REQUESTS`).
pub const DEFAULT_MAX_REQUESTS: u32 = 5000;
/// Default wall-clock budget for a configuration read (`DEFAULT_MAX_DURATION_MS`).
pub const DEFAULT_MAX_DURATION_SECS: u64 = 15 * 60;

/// Canonical `DataStorePrincipalType` strings (`Types/DataSecurity/DataStoreAccess.ts`).
pub mod principal_type {
    /// Anyone on the internet or any cloud account.
    pub const PUBLIC: &str = "Public";
    /// A cloud account or canonical user.
    pub const ACCOUNT: &str = "Account";
    /// An IAM or project role.
    pub const ROLE: &str = "Role";
    /// A human or IAM user.
    pub const USER: &str = "User";
    /// A group or domain.
    pub const GROUP: &str = "Group";
    /// An Azure Entra service principal.
    pub const SERVICE_PRINCIPAL: &str = "Service Principal";
    /// A Google Cloud service account.
    pub const SERVICE_ACCOUNT: &str = "Service Account";
    /// A cloud service or authorized view/routine/dataset.
    pub const SERVICE: &str = "Service";
}

/// What a cloud connection's data-security configuration read found (`CloudDataSecurityReadResult`).
#[derive(Debug, Clone, Default)]
pub struct CloudDataSecurityReadResult {
    /// Stores found with their posture facts, access entries, and tags.
    pub stores: Vec<CloudStoreRead>,
    /// Warnings describing partial refusals, caps, or failures.
    pub warnings: Vec<String>,
    /// `true` when every account/region/listing finished within limits.
    pub complete: bool,
}

/// Flattens newlines and trims to at most [`MAX_MESSAGE_LENGTH`] characters.
pub fn shorten(text: &str) -> String {
    let flat = text.split('\n').collect::<Vec<_>>().join(" ");
    let trimmed = flat.trim();
    if trimmed.chars().count() > MAX_MESSAGE_LENGTH {
        let prefix: String = trimmed.chars().take(MAX_MESSAGE_LENGTH - 3).collect();
        format!("{prefix}...")
    } else {
        trimmed.to_string()
    }
}

/// Deduplicates and sorts a list of strings.
pub fn unique_sorted(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let set: BTreeSet<String> = values.into_iter().collect();
    set.into_iter().collect()
}

/// Deduplicates a list of strings preserving first-seen order.
pub fn unique_in_order(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for value in values {
        if seen.insert(value.clone()) {
            out.push(value);
        }
    }
    out
}

/// Normalizes cloud tags or labels JSON (`{k: v}`) into a clean `Map<String, Value>` of strings.
pub fn normalize_cloud_tags(value: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(obj) = value.and_then(Value::as_object) else {
        return out;
    };
    for (raw_key, raw_val) in obj {
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let val = match raw_val {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Null => String::new(),
            _ => continue,
        };
        out.insert(key.to_string(), Value::String(val));
    }
    out
}

/// Appends a line to `posture["readWarnings"]` if not already present and under `cap`.
pub fn add_posture_warning(posture: &mut Map<String, Value>, line: String, cap: Option<usize>) {
    let entry = posture
        .entry("readWarnings".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(array) = entry.as_array_mut() else {
        return;
    };
    if array.iter().any(|v| v.as_str() == Some(line.as_str())) {
        return;
    }
    if cap.is_some_and(|limit| array.len() >= limit) {
        return;
    }
    array.push(Value::String(line));
}

/// Three-valued fact helpers matching Node's `anyOf` / `allOf` / `notOf`.
pub fn fact_any_of(facts: &[Option<bool>]) -> Option<bool> {
    if facts.contains(&Some(true)) {
        return Some(true);
    }
    if facts.contains(&None) {
        None
    } else {
        Some(false)
    }
}

/// Three-valued conjunction: `Some(false)` beats `None`, `None` beats `Some(true)`.
pub fn fact_all_of(facts: &[Option<bool>]) -> Option<bool> {
    if facts.contains(&Some(false)) {
        return Some(false);
    }
    if facts.contains(&None) {
        None
    } else {
        Some(true)
    }
}

/// Three-valued negation.
pub fn fact_not(fact: Option<bool>) -> Option<bool> {
    fact.map(|b| !b)
}

/// Inserts a three-valued boolean fact (`true`, `false`, or `null`) into a posture map.
pub fn set_fact(posture: &mut Map<String, Value>, key: &str, value: Option<bool>) {
    let json_val = match value {
        Some(b) => Value::Bool(b),
        None => Value::Null,
    };
    posture.insert(key.to_string(), json_val);
}

/// Inserts an optional string list into a posture map only when `Some`.
pub fn set_string_list(posture: &mut Map<String, Value>, key: &str, values: Option<Vec<String>>) {
    if let Some(list) = values {
        posture.insert(
            key.to_string(),
            Value::Array(list.into_iter().map(Value::String).collect()),
        );
    }
}
