//! What a project protects (`Types/SecurityPlaybook/SecurityProtectedEntity.ts`): the users, hosts,
//! containers, addresses, domains and files that no playbook contains and the blocklist never
//! blocks, how each is written, and which of them a value is under.

use crate::security_data_hooks::common::{object, select, table, text_of};
use crate::security_data_hooks::network_address_block::{self, contains_block};
use crate::security_data_hooks::security_block_indicator::{read_domain, read_hash, read_url};
use crate::security_signals::entities::{
    ENTITY_CONTAINER, ENTITY_DOMAIN, ENTITY_FILE_HASH, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_URL,
    ENTITY_USER,
};
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_model_hooks::js;
use serde_json::json;

/// The kinds of entity a project protects (`PROTECTED_ENTITY_TYPES`).
pub const PROTECTED_ENTITY_TYPES: [&str; 6] = [
    ENTITY_USER,
    ENTITY_HOST,
    ENTITY_CONTAINER,
    ENTITY_IP_ADDRESS,
    ENTITY_DOMAIN,
    ENTITY_FILE_HASH,
];

/// The longest value protected.
pub const PROTECTED_ENTITY_VALUE_MAX_LENGTH: usize = 500;
/// What stands for any text in the name of a user, a host or a container.
const WILDCARD: char = '*';
/// What protects every name under a domain.
const SUBDOMAINS_PREFIX: &str = "*.";
/// The most rules of a project read.
const LIMIT_PER_PROJECT: u32 = 10_000;

/// One entry of a project's list (`ProtectedEntityRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedEntityRule {
    /// What it protects.
    pub entity_type: String,
    /// The name, address, domain or hash.
    pub value: String,
}

/// A value as a list keeps it (`normalizeProtectedEntityValue`): trimmed, its wildcards single.
pub fn normalize_value(value: &str) -> String {
    let mut text = js::trim(value).to_string();
    while text.contains("**") {
        text = text.replace("**", "*");
    }
    text
}

/// An address or a range as it is protected, or `None` for text that is neither
/// (`normalizeProtectedAddressValue`).
pub fn normalize_address(value: &str) -> Option<String> {
    network_address_block::parse(value).map(|block| block.text)
}

/// A domain, or every name under one, as it is protected, or `None` for text that is neither
/// (`normalizeProtectedDomainValue`).
pub fn normalize_domain(value: &str) -> Option<String> {
    let text = js::trim(value);
    match text.strip_prefix(SUBDOMAINS_PREFIX) {
        Some(domain) => read_domain(domain).map(|domain| format!("{SUBDOMAINS_PREFIX}{domain}")),
        None => read_domain(text),
    }
}

/// A file's hash as it is protected, or `None` (`normalizeProtectedFileHashValue`).
pub fn normalize_file_hash(value: &str) -> Option<String> {
    read_hash(value).map(|hash| hash.hash)
}

/// Whether `domain` is `parent` or a name under it (`isDomainAtOrUnder`).
fn is_domain_at_or_under(domain: &str, parent: &str) -> bool {
    domain == parent
        || domain
            .strip_suffix(parent)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// Whether blocking `value` would reach a protected domain (`matchesProtectedDomain`): a block of
/// a domain reaches the names under it, one of a URL only its host.
pub(crate) fn matches_domain(entry: &str, value: &str) -> bool {
    let Some(entry) = normalize_domain(entry) else {
        return false;
    };
    let (protected, with_subdomains) = match entry.strip_prefix(SUBDOMAINS_PREFIX) {
        Some(domain) => (domain, true),
        None => (entry.as_str(), false),
    };
    if let Some(url) = read_url(value) {
        return !url.is_address_host
            && (url.host == protected
                || (with_subdomains && is_domain_at_or_under(&url.host, protected)));
    }
    read_domain(value).is_some_and(|domain| {
        is_domain_at_or_under(protected, &domain)
            || (with_subdomains && is_domain_at_or_under(&domain, protected))
    })
}

/// Whether an address or range shares an address with a protected one (`matchesProtectedAddress`).
fn matches_address(entry: &str, value: &str) -> bool {
    match (
        network_address_block::parse(entry),
        network_address_block::parse(value),
    ) {
        (Some(entry), Some(value)) => {
            contains_block(&entry, &value) || contains_block(&value, &entry)
        }
        _ => false,
    }
}

/// Whether a name is one a pattern protects, `*` standing for any text, in any case
/// (`matchesProtectedEntityPattern`).
pub fn matches_pattern(pattern: &str, value: &str) -> bool {
    let wanted = normalize_value(pattern).to_lowercase();
    let text = js::trim(value).to_lowercase();
    if wanted.is_empty() || text.is_empty() {
        return false;
    }
    let pieces: Vec<&str> = wanted.split(WILDCARD).collect();
    let [first, middle @ .., last] = pieces.as_slice() else {
        return wanted == text;
    };
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    for piece in middle.iter().filter(|piece| !piece.is_empty()) {
        let Some((_, after)) = rest.split_once(piece) else {
            return false;
        };
        rest = after;
    }
    rest.ends_with(last)
}

/// The first entry of `rules` that protects `value`, of the kind `entity_type` - a URL by its
/// domain (`findProtectingRule`).
pub fn find_protecting_rule<'a>(
    rules: &'a [ProtectedEntityRule],
    entity_type: &str,
    value: &str,
) -> Option<&'a ProtectedEntityRule> {
    let wanted = if entity_type == ENTITY_URL {
        ENTITY_DOMAIN
    } else {
        entity_type
    };
    rules.iter().find(|rule| {
        rule.entity_type == wanted
            && match wanted {
                ENTITY_IP_ADDRESS => matches_address(&rule.value, value),
                ENTITY_DOMAIN => matches_domain(&rule.value, value),
                ENTITY_FILE_HASH => normalize_file_hash(&rule.value)
                    .is_some_and(|entry| normalize_file_hash(value) == Some(entry)),
                _ => matches_pattern(&rule.value, value),
            }
    })
}

/// What `project_id` protects of the kind `entity_type` (`SecurityProtectedEntityService.getRules`).
///
/// # Errors
///
/// When the list cannot be read.
pub async fn protected_rules(
    service: &PgService,
    project_id: &str,
    entity_type: &str,
) -> Result<Vec<ProtectedEntityRule>, DbError> {
    let found = service
        .find_by(
            table("SecurityProtectedEntity")?,
            object([
                ("projectId", json!(project_id)),
                ("entityType", json!(entity_type)),
            ]),
            Some(&select(&["entityType", "value"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| {
            Some(ProtectedEntityRule {
                entity_type: text_of(row, "entityType")?.to_string(),
                value: text_of(row, "value")
                    .filter(|value| !value.is_empty())?
                    .to_string(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protects(entity_type: &str, entry: &str, kind: &str, value: &str) -> bool {
        let rules = [ProtectedEntityRule {
            entity_type: entity_type.to_string(),
            value: entry.to_string(),
        }];
        find_protecting_rule(&rules, kind, value).is_some()
    }

    #[test]
    fn a_name_is_matched_whole_with_stars_for_any_text_in_any_case() {
        for (pattern, value, is_protected) in [
            ("Administrator", " administrator ", true),
            ("admin", "administrator", false),
            ("svc-*", "SVC-backup", true),
            ("*-dc-*", "eu-dc-01", true),
            ("*-dc-*", "eu-dc", false),
            ("kube-system/*", "kube-system/", true),
            ("a*b*a", "aba", true),
            ("a*a", "a", false),
            ("**", "anything", true),
            ("", "anything", false),
            ("*", " ", false),
        ] {
            assert_eq!(
                matches_pattern(pattern, value),
                is_protected,
                "{pattern} {value}"
            );
        }
        assert!(protects("Host", "dc-*", "Host", "DC-01"));
        assert!(!protects("Host", "dc-*", "User", "dc-01"));
    }

    #[test]
    fn an_address_is_protected_from_any_range_it_shares_an_address_with() {
        let protects = |entry, value| protects("IP Address", entry, "IP Address", value);
        assert!(protects("203.0.113.0/24", "203.0.113.9"));
        assert!(protects("203.0.113.9", "203.0.113.0/24"));
        assert!(!protects("203.0.113.0/24", "198.51.100.1"));
        assert!(protects("2001:db8::/32", "2001:db8::1"));
        assert!(!protects("not an address", "203.0.113.9"));
    }

    #[test]
    fn a_domain_is_protected_from_a_block_that_reaches_it() {
        let domain = |entry, value| protects("Domain", entry, "Domain", value);
        let url = |entry, value| protects("Domain", entry, "URL", value);
        assert!(domain("example.com", "EXAMPLE.com."));
        // A block of a domain takes the names under it along.
        assert!(domain("api.example.com", "example.com"));
        assert!(!domain("example.com", "api.example.com"));
        assert!(domain("*.example.com", "api.example.com"));
        assert!(!domain("*.example.com", "badexample.com"));
        assert!(url("example.com", "https://example.com/login"));
        assert!(!url("example.com", "https://api.example.com/login"));
        assert!(url("*.example.com", "https://api.example.com/login"));
        assert!(!url("*.example.com", "https://203.0.113.9/login"));
    }

    #[test]
    fn a_file_is_protected_by_its_hash_and_values_are_kept_one_way() {
        let md5 = "0123456789abcdef0123456789abcdef";
        assert!(protects("File Hash", &md5.to_uppercase(), "File Hash", md5));
        assert!(!protects("File Hash", "nope", "File Hash", "nope"));
        assert_eq!(normalize_value("  svc-***x "), "svc-*x");
        assert_eq!(
            normalize_address("203.0.113.77/24").as_deref(),
            Some("203.0.113.0/24")
        );
        assert_eq!(
            normalize_domain(" *.Example.COM ").as_deref(),
            Some("*.example.com")
        );
        assert_eq!(normalize_domain("localhost"), None);
        assert_eq!(normalize_file_hash("xyz"), None);
    }
}
