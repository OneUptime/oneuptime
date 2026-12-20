//! What a detection is about, as Node's `Types/SecurityCase/SecurityEntity.ts` reads it: a
//! user, a host, an address, a domain..., typed by the field it came from or by its own shape,
//! merged without repeats and kept only when OneUptime could act on it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `SecurityEntityType.User`.
pub const ENTITY_USER: &str = "User";
/// `SecurityEntityType.Host`.
pub const ENTITY_HOST: &str = "Host";
/// `SecurityEntityType.IpAddress`.
pub const ENTITY_IP_ADDRESS: &str = "IP Address";
/// `SecurityEntityType.Domain`.
pub const ENTITY_DOMAIN: &str = "Domain";
/// `SecurityEntityType.Url`.
pub const ENTITY_URL: &str = "URL";
/// `SecurityEntityType.FileHash`.
pub const ENTITY_FILE_HASH: &str = "File Hash";
/// `SecurityEntityType.Process`.
pub const ENTITY_PROCESS: &str = "Process";
/// `SecurityEntityType.DataStore`.
pub const ENTITY_DATA_STORE: &str = "Data Store";
/// `SecurityEntityType.Container`.
pub const ENTITY_CONTAINER: &str = "Container";
/// `SecurityEntityType.Other`.
pub const ENTITY_OTHER: &str = "Other";

/// Every entity type, as Node's enum lists them.
pub const ENTITY_TYPES: [&str; 10] = [
    ENTITY_USER,
    ENTITY_HOST,
    ENTITY_IP_ADDRESS,
    ENTITY_DOMAIN,
    ENTITY_URL,
    ENTITY_FILE_HASH,
    ENTITY_PROCESS,
    ENTITY_DATA_STORE,
    ENTITY_CONTAINER,
    ENTITY_OTHER,
];

/// The most entities a case or a detection keeps (`SECURITY_ENTITY_LIMIT`).
pub const SECURITY_ENTITY_LIMIT: usize = 50;

/// A data store's entity value starts so (`DATA_STORE_ENTITY_PREFIX`).
const DATA_STORE_ENTITY_PREFIX: &str = "data-store:";

/// What a scrub rule leaves where it redacted a value.
pub const SCRUB_REDACTED_PLACEHOLDER: &str = "[REDACTED]";
/// What a scrub rule leaves where it masked a value.
pub const SCRUB_MASK_MARK: &str = "***";

/// One thing a detection is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityEntity {
    /// Its type (`SecurityEntityType`).
    #[serde(rename = "type")]
    pub entity_type: String,
    /// Its value, as the event wrote it.
    pub value: String,
}

impl SecurityEntity {
    /// An entity of `entity_type` and `value`.
    pub fn new(entity_type: &str, value: &str) -> Self {
        Self {
            entity_type: entity_type.to_string(),
            value: value.to_string(),
        }
    }

    /// The entity as a JSON object, as the `entities` columns keep it.
    pub fn to_json(&self) -> Value {
        serde_json::json!({ "type": self.entity_type, "value": self.value })
    }
}

/// The entity type of the security event field `field`, by its name
/// (`securityEntityTypeForField`).
pub fn security_entity_type_for_field(field: Option<&str>) -> Option<&'static str> {
    let name = field.map(str::trim).unwrap_or("");
    if name.is_empty() {
        return None;
    }
    let typed = match name {
        "principalUser" | "targetUser" => Some(ENTITY_USER),
        "principalHost" | "targetHost" => Some(ENTITY_HOST),
        "principalIp" | "targetIp" => Some(ENTITY_IP_ADDRESS),
        "principalProcess"
        | "processName"
        | "processPath"
        | "processCommandLine"
        | "parentProcessName"
        | "parentProcessPath"
        | "parentProcessCommandLine" => Some(ENTITY_PROCESS),
        "targetResource" => return None,
        _ => None,
    };
    if typed.is_some() {
        return typed;
    }
    let lower = name.to_lowercase();
    let ends_with_word = |words: &[&str]| {
        words.iter().any(|word| {
            lower == *word
                || lower.ends_with(&format!(".{word}"))
                || lower.ends_with(&format!("_{word}"))
        })
    };
    if ends_with_word(&[
        "user",
        "username",
        "user_name",
        "login",
        "account",
        "arn",
        "email",
        "upn",
    ]) {
        return Some(ENTITY_USER);
    }
    if ends_with_word(&[
        "host",
        "hostname",
        "host_name",
        "computer",
        "computername",
        "device",
        "machine",
    ]) {
        return Some(ENTITY_HOST);
    }
    if ends_with_word(&[
        "ip",
        "ipaddress",
        "ip_address",
        "src_ip",
        "dst_ip",
        "address",
        "addr",
    ]) {
        return Some(ENTITY_IP_ADDRESS);
    }
    None
}

/// Whether `value` is an IPv4 or IPv6 address, as Node's `isIpAddress` reads one.
pub fn is_ip_address(value: &str) -> bool {
    let trimmed = value.trim();
    let octets: Vec<&str> = trimmed.split('.').collect();
    if octets.len() == 4
        && octets.iter().all(|octet| {
            (1..=3).contains(&octet.len()) && octet.bytes().all(|b| b.is_ascii_digit())
        })
    {
        return octets
            .iter()
            .all(|octet| octet.parse::<u32>().is_ok_and(|n| n <= 255));
    }
    if !trimmed.contains(':') {
        return false;
    }
    let groups: Vec<&str> = trimmed.split(':').collect();
    (3..=8).contains(&groups.len())
        && groups
            .iter()
            .all(|group| group.len() <= 4 && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_hash(value: &str) -> bool {
    matches!(value.len(), 32 | 40 | 64 | 128) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_url(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && (2..=16).contains(&scheme.len())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        && !rest.is_empty()
        && !rest.chars().any(char::is_whitespace)
}

fn is_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    if local.is_empty()
        || local.chars().count() > 64
        || local.chars().any(char::is_whitespace)
        || domain.contains('@')
        || domain.chars().any(char::is_whitespace)
    {
        return false;
    }
    let Some((host, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    !host.is_empty()
        && host.chars().count() <= 255
        && (2..=63).contains(&tld.len())
        && tld.chars().all(|c| c.is_ascii_alphabetic())
}

fn is_domain(value: &str) -> bool {
    if !(4..=253).contains(&value.len()) {
        return false;
    }
    let labels: Vec<&str> = value.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let (tld, rest) = labels.split_last().unwrap_or((&"", &[]));
    if !(2..=63).contains(&tld.len()) || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    rest.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

/// What `value` is, by its shape (`inferSecurityEntityType`).
pub fn infer_security_entity_type(value: &str) -> &'static str {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return ENTITY_OTHER;
    }
    if is_data_store_entity_value(trimmed) {
        return ENTITY_DATA_STORE;
    }
    if is_ip_address(trimmed) {
        return ENTITY_IP_ADDRESS;
    }
    if is_hash(trimmed) {
        return ENTITY_FILE_HASH;
    }
    if is_url(trimmed) {
        return ENTITY_URL;
    }
    if is_email(trimmed) {
        return ENTITY_USER;
    }
    if is_domain(trimmed) {
        return ENTITY_DOMAIN;
    }
    ENTITY_OTHER
}

fn is_data_store_entity_value(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.len() > DATA_STORE_ENTITY_PREFIX.len()
        && trimmed
            .get(..DATA_STORE_ENTITY_PREFIX.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(DATA_STORE_ENTITY_PREFIX))
}

/// What a scrub rule left in `value`, if anything (`getScrubPlaceholderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrubPlaceholder {
    Redacted,
    Masked,
    Hashed,
}

fn scrub_placeholder_of(value: &str) -> Option<ScrubPlaceholder> {
    if value.contains(SCRUB_REDACTED_PLACEHOLDER) {
        return Some(ScrubPlaceholder::Redacted);
    }
    if value.contains(SCRUB_MASK_MARK) {
        return Some(ScrubPlaceholder::Masked);
    }
    if ou_db_ch::holds_scrub_hash_token(value) {
        return Some(ScrubPlaceholder::Hashed);
    }
    None
}

/// Whether `value` names OneUptime itself, one of its workflows or an API key acting
/// (`isOneUptimeActorPrincipal`).
pub fn is_oneuptime_actor_principal(value: &str) -> bool {
    let text = value.trim();
    if text.eq_ignore_ascii_case("oneuptime") {
        return true;
    }
    ["workflow:", "api-key:"].iter().any(|prefix| {
        text.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
            && text
                .get(prefix.len()..)
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok() && id.len() == 36)
    })
}

/// The types OneUptime acts on (`ACTIONABLE_ENTITY_TYPES`).
const ACTIONABLE_ENTITY_TYPES: [&str; 6] = [
    ENTITY_USER,
    ENTITY_HOST,
    ENTITY_CONTAINER,
    ENTITY_IP_ADDRESS,
    ENTITY_DOMAIN,
    ENTITY_FILE_HASH,
];

/// `entity` as a case keeps it: none for a value a scrub rule hid, a hashed value or
/// OneUptime's own principal as `Other` (`getEntityAsActionable`).
pub fn entity_as_actionable(entity: &SecurityEntity) -> Option<SecurityEntity> {
    let value = entity.value.trim();
    if value.is_empty() {
        return None;
    }
    if !ACTIONABLE_ENTITY_TYPES.contains(&entity.entity_type.as_str()) {
        return if value == SCRUB_REDACTED_PLACEHOLDER {
            None
        } else {
            Some(SecurityEntity::new(&entity.entity_type, value))
        };
    }
    let placeholder = scrub_placeholder_of(value);
    if matches!(
        placeholder,
        Some(ScrubPlaceholder::Redacted | ScrubPlaceholder::Masked)
    ) {
        return None;
    }
    if placeholder == Some(ScrubPlaceholder::Hashed)
        || (entity.entity_type == ENTITY_USER && is_oneuptime_actor_principal(value))
    {
        return Some(SecurityEntity::new(ENTITY_OTHER, value));
    }
    Some(SecurityEntity::new(&entity.entity_type, value))
}

/// Whether a response may act on `entity` as an entity of its kind: what
/// [`entity_as_actionable`] keeps of that kind (`canActOnSecurityEntity`).
pub fn can_act_on_security_entity(entity: &SecurityEntity) -> bool {
    entity_as_actionable(entity).is_some_and(|kept| kept.entity_type == entity.entity_type)
}

/// Every entity of `lists`, each once by its value, case aside; a typed one wins over `Other`;
/// at most [`SECURITY_ENTITY_LIMIT`] (`mergeSecurityEntities`).
pub fn merge_security_entities(lists: &[&[SecurityEntity]]) -> Vec<SecurityEntity> {
    let mut merged: Vec<SecurityEntity> = Vec::new();
    for list in lists {
        for listed in *list {
            let entity_type = if ENTITY_TYPES.contains(&listed.entity_type.as_str()) {
                listed.entity_type.clone()
            } else {
                infer_security_entity_type(&listed.value).to_string()
            };
            let Some(entity) =
                entity_as_actionable(&SecurityEntity::new(&entity_type, &listed.value))
            else {
                continue;
            };
            let key = entity.value.to_lowercase();
            if let Some(existing) = merged.iter_mut().find(|e| e.value.to_lowercase() == key) {
                if existing.entity_type == ENTITY_OTHER && entity.entity_type != ENTITY_OTHER {
                    existing.entity_type = entity.entity_type;
                }
                continue;
            }
            if merged.len() >= SECURITY_ENTITY_LIMIT {
                continue;
            }
            merged.push(entity);
        }
    }
    merged
}

/// The entities of an event's observables, each typed by its shape (`entitiesFromObservables`).
pub fn entities_from_observables(observables: &[String]) -> Vec<SecurityEntity> {
    let entities: Vec<SecurityEntity> = observables
        .iter()
        .map(|value| SecurityEntity::new(infer_security_entity_type(value), value))
        .collect();
    merge_security_entities(&[&entities])
}

/// The entities a stored `entities` column holds (`readSecurityEntities`).
pub fn read_security_entities(value: Option<&Value>) -> Vec<SecurityEntity> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let record = item.as_object()?;
            let value = record.get("value")?.as_str()?;
            if value.trim().is_empty() {
                return None;
            }
            let entity_type = record
                .get("type")
                .and_then(Value::as_str)
                .filter(|t| ENTITY_TYPES.contains(t))
                .unwrap_or(ENTITY_OTHER);
            Some(SecurityEntity::new(entity_type, value))
        })
        .collect()
}

/// `entities` as a JSON array, as the `entities` columns keep them.
pub fn entities_to_json(entities: &[SecurityEntity]) -> Value {
    Value::Array(entities.iter().map(SecurityEntity::to_json).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_typed_by_its_shape() {
        assert_eq!(infer_security_entity_type("203.0.113.7"), ENTITY_IP_ADDRESS);
        assert_eq!(infer_security_entity_type("2001:db8::1"), ENTITY_IP_ADDRESS);
        assert_eq!(infer_security_entity_type("999.1.1.1"), ENTITY_OTHER);
        assert_eq!(
            infer_security_entity_type("d41d8cd98f00b204e9800998ecf8427e"),
            ENTITY_FILE_HASH
        );
        assert_eq!(
            infer_security_entity_type("https://evil.example/x"),
            ENTITY_URL
        );
        assert_eq!(infer_security_entity_type("alice@example.com"), ENTITY_USER);
        assert_eq!(
            infer_security_entity_type("evil.example.com"),
            ENTITY_DOMAIN
        );
        assert_eq!(
            infer_security_entity_type("data-store:abc"),
            ENTITY_DATA_STORE
        );
        assert_eq!(infer_security_entity_type("alice"), ENTITY_OTHER);
    }

    #[test]
    fn a_field_types_its_values() {
        assert_eq!(
            security_entity_type_for_field(Some("principalIp")),
            Some(ENTITY_IP_ADDRESS)
        );
        assert_eq!(security_entity_type_for_field(Some("targetResource")), None);
        assert_eq!(
            security_entity_type_for_field(Some("source.user")),
            Some(ENTITY_USER)
        );
        assert_eq!(
            security_entity_type_for_field(Some("client_ip")),
            Some(ENTITY_IP_ADDRESS)
        );
        assert_eq!(
            security_entity_type_for_field(Some("device")),
            Some(ENTITY_HOST)
        );
        assert_eq!(security_entity_type_for_field(Some("message")), None);
    }

    #[test]
    fn entities_merge_once_by_value_typed_over_other_and_hidden_values_are_dropped() {
        let first = vec![
            SecurityEntity::new(ENTITY_OTHER, "Alice"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "[REDACTED]"),
            SecurityEntity::new(ENTITY_USER, "oneuptime"),
        ];
        let second = vec![SecurityEntity::new(ENTITY_USER, "alice")];
        let merged = merge_security_entities(&[&first, &second]);
        assert_eq!(
            merged,
            vec![
                SecurityEntity::new(ENTITY_USER, "Alice"),
                SecurityEntity::new(ENTITY_OTHER, "oneuptime"),
            ]
        );
    }
}
