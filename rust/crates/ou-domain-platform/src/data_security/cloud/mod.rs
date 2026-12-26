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

use super::access::AccessEntry;
use super::discovery::CloudStoreRead;
use super::posture::{ACCESS, READ_IN_PART};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashSet};

/// The most warnings a single cloud configuration read keeps (`MAX_WARNINGS`).
pub const MAX_WARNINGS: usize = 50;
/// The most read warnings kept on a single store (`MAX_STORE_WARNINGS`).
pub const MAX_STORE_WARNINGS: usize = 20;
/// The most access entries of one store kept from a read of Google Cloud or Azure.
const MAX_ACCESS_ENTRIES: usize = 500;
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

/// Inserts a list into a posture map, or `null` when the reader could not tell what is on it. A
/// kind without such a setting gets neither.
pub fn set_string_list(posture: &mut Map<String, Value>, key: &str, values: Option<Vec<String>>) {
    let fact = values.map_or(Value::Null, |list| {
        Value::Array(list.into_iter().map(Value::String).collect())
    });
    posture.insert(key.to_string(), fact);
}

/// What a reader found of a list it may not have seen all of: what is on it, and nobody only when
/// it `is_whole`.
pub fn found_or_unknown(found: Vec<String>, is_whole: bool) -> Option<Vec<String>> {
    (is_whole || !found.is_empty()).then_some(found)
}

/// The first entry of each `key_of`, and no more than a store of Google Cloud or Azure keeps:
/// where that leaves some out, `posture` says so.
pub fn keep_entries(
    posture: &mut Map<String, Value>,
    entries: Vec<AccessEntry>,
    key_of: impl Fn(&AccessEntry) -> String,
) -> Vec<AccessEntry> {
    let mut seen = HashSet::new();
    let mut kept: Vec<AccessEntry> = entries
        .into_iter()
        .filter(|entry| seen.insert(key_of(entry)))
        .collect();
    if kept.len() > MAX_ACCESS_ENTRIES {
        kept.truncate(MAX_ACCESS_ENTRIES);
        note_read_in_part(posture, ACCESS);
        let line = format!(
            "More identities reach it than one read lists: the first {MAX_ACCESS_ENTRIES} are listed."
        );
        add_posture_warning(posture, line, Some(MAX_STORE_WARNINGS));
    }
    kept
}

/// The warning of a store whose copies are not all in a region the read could tell.
pub const COPIES_REGION_UNREAD: &str = "Could not tell the region of every copy of it.";

/// Notes that the reader saw only a part of what is under `key` ([`READ_IN_PART`]).
pub fn note_read_in_part(posture: &mut Map<String, Value>, key: &str) {
    let entry = posture
        .entry(READ_IN_PART.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(keys) = entry.as_array_mut() {
        if !keys.iter().any(|known| known.as_str() == Some(key)) {
            keys.push(Value::String(key.to_string()));
        }
    }
}

/// Returns `true` when `region` matches canonical AWS region naming across commercial, China,
/// GovCloud, and ISO partitions (`us-east-1`, `ap-southeast-2`, `cn-northwest-1`,
/// `us-gov-west-1`, `us-iso-east-1`, `us-isob-east-1`, `eu-isoe-west-1`, `us-isof-south-1`).
pub fn is_aws_region(region: &str) -> bool {
    let parts: Vec<&str> = region.split('-').collect();
    let (prefix, middle, suffix) = match parts.as_slice() {
        [p, m, s] => (*p, *m, *s),
        [p, "gov" | "iso" | "isob" | "isoe" | "isof", m, s] => (*p, *m, *s),
        _ => return false,
    };
    prefix.len() == 2
        && prefix.bytes().all(|b| b.is_ascii_lowercase())
        && (2..=12).contains(&middle.len())
        && middle.bytes().all(|b| b.is_ascii_lowercase())
        && (1..=2).contains(&suffix.len())
        && suffix.bytes().all(|b| b.is_ascii_digit())
}

fn is_gcp_project_segment(segment: &str, min_len: usize) -> bool {
    let bytes = segment.as_bytes();
    (min_len..=30).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_gcp_domain_prefix(domain: &str) -> bool {
    if domain.is_empty() || !domain.contains('.') {
        return false;
    }
    domain.split('.').all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && bytes
                .first()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && bytes
                .last()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    })
}

/// Returns `true` when `project_id` is a valid Google Cloud project ID:
/// - a standard project ID (`4..=30` chars: lowercase ASCII letters, digits, hyphens, starting
///   with a letter and not ending with a hyphen; covering both modern 6..=30 IDs and legacy
///   4–5 char IDs), OR
/// - a legacy domain-scoped project ID (`<domain>:<project>`, total length `<= 63`, valid
///   lowercase DNS domain labels with no path traversal, followed by a valid project segment).
pub fn is_valid_gcp_project_id(project_id: &str) -> bool {
    if project_id.len() > 63 {
        return false;
    }
    if let Some((domain, project)) = project_id.split_once(':') {
        !project.contains(':') && is_gcp_domain_prefix(domain) && is_gcp_project_segment(project, 1)
    } else {
        is_gcp_project_segment(project_id, 4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_list_that_could_not_be_read_is_null_and_one_read_in_part_is_named() {
        let mut posture = Map::new();
        let names = || vec!["111122223333".to_string()];
        set_string_list(&mut posture, "none", found_or_unknown(Vec::new(), true));
        set_string_list(&mut posture, "unread", found_or_unknown(Vec::new(), false));
        set_string_list(&mut posture, "some", found_or_unknown(names(), false));
        note_read_in_part(&mut posture, "some");
        note_read_in_part(&mut posture, "some");
        assert_eq!(
            Value::Object(posture),
            json!({
                "none": [], "unread": null, "some": ["111122223333"], "factsReadInPart": ["some"]
            })
        );
    }

    #[test]
    fn validates_canonical_aws_regions_across_all_partitions() {
        for valid in [
            "us-east-1",
            "us-west-2",
            "ap-southeast-2",
            "ap-southeast-10",
            "cn-north-1",
            "cn-northwest-1",
            "us-gov-west-1",
            "us-gov-east-1",
            "us-iso-east-1",
            "us-isob-east-1",
            "eu-isoe-west-1",
            "us-isof-south-1",
        ] {
            assert!(is_aws_region(valid), "expected valid AWS region: {valid}");
        }
        for invalid in [
            "",
            "us-east",
            "us-east-123",
            "us-east-",
            "US-EAST-1",
            "us-a-b-c-d-1",
            "us-unknown-west-1",
            "../us-east-1",
            "us-east-1/foo",
            "1s-east-1",
        ] {
            assert!(
                !is_aws_region(invalid),
                "expected invalid AWS region: {invalid}"
            );
        }
    }

    #[test]
    fn validates_standard_and_domain_scoped_gcp_project_ids_and_rejects_traversal() {
        for valid in [
            "abcd",
            "my-project-123",
            "bigquery-public-data",
            "a12345678901234567890123456789",
            "example.com:my-project-123",
            "google.com:cloudsdktool",
            "sub.example.co.uk:app-1",
            "example.com:a",
        ] {
            assert!(
                is_valid_gcp_project_id(valid),
                "expected valid GCP project ID: {valid}"
            );
        }
        for invalid in [
            "",
            "abc",
            "1abcde",
            "my-project-",
            "My-Project",
            "../foo",
            "foo/bar",
            "example..com:proj",
            ".example.com:proj",
            "example.com.:proj",
            "example:proj",
            "example.com:my:proj",
            "example.com:-proj",
            "example.com:proj-",
            "example.com:1proj",
            "a123456789012345678901234567890", // 31 chars without domain
            &"a".repeat(64),
            &format!("{}:proj", "a.b".repeat(22)), // > 63 chars
        ] {
            assert!(
                !is_valid_gcp_project_id(invalid),
                "expected invalid GCP project ID: {invalid}"
            );
        }
    }
}
