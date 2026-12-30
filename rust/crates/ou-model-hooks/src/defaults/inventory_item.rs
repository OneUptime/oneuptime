//! `InventoryItem` create hooks (`InventoryItemService.onBeforeCreate`, `#16628`).
//!
//! Enforces that every non-root create (and any create without an explicit `entityKey`) is
//! treated as `source = "manual"`, confined to [`MANUAL_ENTITY_TYPES`], stamped with a
//! canonical SHA-256 `entityKey` matching `Common/Utils/Telemetry/EntityKey.ts`, and given
//! `firstSeenAt` / `lastSeenAt` timestamps.

use super::{extract_str, is_missing_str};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// `EntitySource.Manual` (`Common/Types/Telemetry/EntitySource.ts`).
pub(super) const ENTITY_SOURCE_MANUAL: &str = "manual";

/// `MANUAL_ENTITY_IDENTITY_ATTRIBUTE` (`Common/Utils/Telemetry/EntityKey.ts`).
pub(super) const MANUAL_ENTITY_IDENTITY_ATTRIBUTE: &str = "oneuptime.entity.name";

/// `ColumnLength.ShortText` (`Common/Types/Database/ColumnLength.ts`).
const SHORT_TEXT_MAX_LEN: usize = 100;

/// `MANUAL_ENTITY_TYPES` (`Common/Types/Telemetry/EntityTypeGroups.ts`), in Node's iteration order.
pub(super) const MANUAL_ENTITY_TYPES: &[&str] =
    &["external.service", "external.database", "appliance"];

/// Canonical identity-value form (`canonicalizeEntityValue`): trimmed and lowercased.
pub(super) fn canonicalize_entity_value(value: &str) -> String {
    value.trim().to_lowercase()
}

/// Escapes `\`, `|`, and `=` in entity key preimage tokens (`escapeIdentityToken`).
fn escape_identity_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        if matches!(ch, '\\' | '|' | '=') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Computes the 16-hex-char SHA-256 entity key for a manual `InventoryItem`
/// (`keyForManualEntity` / `computeEntityKey` in `EntityKey.ts`).
pub(super) fn compute_manual_entity_key(
    project_id: &str,
    entity_type: &str,
    display_name: &str,
) -> String {
    let canonical = canonicalize_entity_value(display_name);
    let preimage = format!(
        "{project_id}|{entity_type}|{}={}",
        escape_identity_token(MANUAL_ENTITY_IDENTITY_ATTRIBUTE),
        escape_identity_token(&canonical),
    );
    let digest = Sha256::digest(preimage.as_bytes());
    hex::encode(digest)[..16].to_string()
}

#[derive(Debug, Default)]
pub(super) struct InventoryItemHooks;

#[async_trait]
impl ModelHooks for InventoryItemHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            create_by.data.remove("entityKey");
            create_by.data.insert(
                "source".to_string(),
                Value::String(ENTITY_SOURCE_MANUAL.to_string()),
            );
        }

        if is_missing_str(create_by.data.get("entityKey")) {
            create_by.data.insert(
                "source".to_string(),
                Value::String(ENTITY_SOURCE_MANUAL.to_string()),
            );
        }

        let source = extract_str(create_by.data.get("source")).unwrap_or_default();
        if source != ENTITY_SOURCE_MANUAL {
            return Ok(OnCreate::new(create_by));
        }

        let Some(project_id) = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id())
        else {
            return Err(DbError::BadData("Project ID is required.".to_string()));
        };

        let entity_type = extract_str(create_by.data.get("entityType"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DbError::BadData("Entity Type is required.".to_string()))?;

        if !MANUAL_ENTITY_TYPES.contains(&entity_type.as_str()) {
            return Err(DbError::BadData(format!(
                "Entities of type {entity_type} are discovered automatically and cannot be created manually. Manually creatable types are: {}.",
                MANUAL_ENTITY_TYPES.join(", ")
            )));
        }

        let display_name = extract_str(create_by.data.get("displayName"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DbError::BadData("Name is required for a manually created entity.".to_string())
            })?;

        let display_name: String = display_name.chars().take(SHORT_TEXT_MAX_LEN).collect();
        let canonical_name = canonicalize_entity_value(&display_name);

        let mut identifying = Map::new();
        identifying.insert(
            MANUAL_ENTITY_IDENTITY_ATTRIBUTE.to_string(),
            Value::String(canonical_name),
        );

        let entity_key = compute_manual_entity_key(&project_id, &entity_type, &display_name);

        create_by
            .data
            .insert("entityType".to_string(), Value::String(entity_type));
        create_by
            .data
            .insert("displayName".to_string(), Value::String(display_name));
        create_by.data.insert(
            "identifyingAttributes".to_string(),
            Value::Object(identifying),
        );
        create_by
            .data
            .insert("entityKey".to_string(), Value::String(entity_key));

        let now = Value::String(Utc::now().to_rfc3339());
        if create_by.data.get("firstSeenAt").is_none_or(Value::is_null) {
            create_by
                .data
                .insert("firstSeenAt".to_string(), now.clone());
        }
        if create_by.data.get("lastSeenAt").is_none_or(Value::is_null) {
            create_by.data.insert("lastSeenAt".to_string(), now);
        }

        Ok(OnCreate::new(create_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_schema_ir::find_pg_table;

    /// OneUptime discovers most entities itself: the list holds their types, a create refuses them.
    #[test]
    fn the_reference_says_which_entities_people_add() {
        let [others @ .., last] = MANUAL_ENTITY_TYPES else {
            return assert!(!MANUAL_ENTITY_TYPES.is_empty());
        };
        let says = format!("A create takes {} or {last}:", others.join(", "));
        let entity_type =
            find_pg_table("InventoryItem").and_then(|table| table.find_column("entityType"));
        let said = entity_type.and_then(|column| column.description);
        assert!(said.is_some_and(|said| said.contains(&says)), "{said:?}");
        let listed = entity_type.map_or(&[][..], |column| column.values_it_takes());
        assert!(MANUAL_ENTITY_TYPES.iter().all(|kind| listed.contains(kind)));
    }

    #[test]
    fn manual_entity_key_matches_node_canonical_hash_and_escaping() {
        let project_id = "11111111-1111-4111-8111-111111111111";
        let key_plain = compute_manual_entity_key(project_id, "external.service", "  Stripe API  ");
        let key_lower = compute_manual_entity_key(project_id, "external.service", "stripe api");
        assert_eq!(key_plain, key_lower);
        assert_eq!(key_plain.len(), 16);

        let expected_preimage =
            format!("{project_id}|external.service|oneuptime.entity.name=stripe api");
        let expected = hex::encode(Sha256::digest(expected_preimage.as_bytes()))[..16].to_string();
        assert_eq!(key_plain, expected);

        let key_escaped = compute_manual_entity_key(project_id, "appliance", r"a\b|c=d");
        let expected_escaped_preimage =
            format!(r"{project_id}|appliance|oneuptime.entity.name=a\\b\|c\=d");
        let expected_escaped =
            hex::encode(Sha256::digest(expected_escaped_preimage.as_bytes()))[..16].to_string();
        assert_eq!(key_escaped, expected_escaped);
    }
}
