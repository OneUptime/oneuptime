//! `NetworkDeviceRole` create and update hooks (`NetworkDeviceRoleService`, `#16634`).
//!
//! Normalizes and validates `topologyIcon` on both create and update
//! (`normalizeRoleIconInWrite`), and derives a project-unique lowerCamelCase `key`
//! on create (`buildUniqueDeviceRoleKey`, reading existing project keys as root).

use super::{extract_str, is_missing_str};
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use ou_wire::LIMIT_MAX;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// `MAX_KEY_LENGTH` (`Common/Utils/NetworkDevice/DeviceRoleKeyUtil.ts`).
const MAX_KEY_LENGTH: usize = 100;

/// `FALLBACK_DEVICE_ROLE_KEY` (`Common/Utils/NetworkDevice/DeviceRoleKeyUtil.ts`).
const FALLBACK_DEVICE_ROLE_KEY: &str = "role";

/// `NETWORK_DEVICE_ROLE_ICONS` (`Common/Types/NetworkDevice/NetworkDeviceRoleIcon.ts`).
pub(super) const NETWORK_DEVICE_ROLE_ICONS: &[&str] = &[
    // Network
    "router",
    "switch",
    "firewall",
    "wireless-access-point",
    "load-balancer",
    "modem",
    "cellular",
    "internet",
    "cloud",
    // Servers and storage
    "server",
    "virtual-machine",
    "storage",
    // Endpoints
    "desktop",
    "laptop",
    "mobile-phone",
    "tablet",
    "ip-phone",
    "printer",
    "camera",
    "display",
    "speaker",
    "barcode-scanner",
    "pos-terminal",
    "kiosk",
    // Power and facilities
    "ups",
    "power",
    "sensor",
    "iot-device",
    "door-access",
];

fn truncate_shown_icon(raw: &str) -> String {
    let mut chars = raw.chars();
    let head: String = chars.by_ref().take(100).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Validates and normalizes `topologyIcon` in place when present (`normalizeRoleIconInWrite`).
pub(super) fn normalize_role_icon_in_write(data: &mut PgRow) -> Result<(), DbError> {
    let Some(value) = data.get("topologyIcon") else {
        return Ok(());
    };

    if value.is_null() {
        return Ok(());
    }

    if let Some(s) = value.as_str() {
        if s.trim().is_empty() {
            data.insert("topologyIcon".to_string(), Value::Null);
            return Ok(());
        }
        let candidate = s.trim().to_ascii_lowercase();
        if NETWORK_DEVICE_ROLE_ICONS.contains(&candidate.as_str()) {
            data.insert("topologyIcon".to_string(), Value::String(candidate));
            return Ok(());
        }
        let shown = truncate_shown_icon(s);
        return Err(DbError::BadData(format!(
            "\"{shown}\" is not a device role icon. Use one of: {}.",
            NETWORK_DEVICE_ROLE_ICONS.join(", ")
        )));
    }

    let sent = value.to_string();
    let shown = truncate_shown_icon(&sent);
    Err(DbError::BadData(format!(
        "\"{shown}\" is not a device role icon. Use one of: {}.",
        NETWORK_DEVICE_ROLE_ICONS.join(", ")
    )))
}

/// Derives a lowerCamelCase key from `name` (`deriveDeviceRoleKey`).
pub(super) fn derive_device_role_key(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();

    if words.is_empty() {
        return FALLBACK_DEVICE_ROLE_KEY.to_string();
    }

    let key = if words.len() == 1 {
        let word = words[0];
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_lowercase(), chars.as_str()),
            None => FALLBACK_DEVICE_ROLE_KEY.to_string(),
        }
    } else {
        let mut out = String::new();
        for (idx, word) in words.iter().enumerate() {
            if idx == 0 {
                out.push_str(&word.to_ascii_lowercase());
            } else {
                let mut chars = word.chars();
                if let Some(first) = chars.next() {
                    out.push(first.to_ascii_uppercase());
                    out.push_str(chars.as_str());
                }
            }
        }
        out
    };

    key.chars().take(MAX_KEY_LENGTH).collect()
}

/// Derives a project-unique device role key with case-insensitive collision checks
/// (`buildUniqueDeviceRoleKey`).
pub(super) fn build_unique_device_role_key(name: &str, taken_keys: &HashSet<String>) -> String {
    let taken: HashSet<String> = taken_keys
        .iter()
        .map(|k| k.trim().to_ascii_lowercase())
        .collect();

    let base = derive_device_role_key(name);
    if !taken.contains(&base.to_ascii_lowercase()) {
        return base;
    }

    for suffix in 2..1000usize {
        let candidate = format!("{base}{suffix}");
        if !taken.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }

    base
}

#[derive(Debug, Default)]
pub(super) struct NetworkDeviceRoleHooks;

impl NetworkDeviceRoleHooks {
    async fn keys_in_project(
        ctx: HookContext<'_>,
        project_id: &str,
    ) -> Result<HashSet<String>, DbError> {
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let query = Map::from_iter([(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        )]);
        let select = Map::from_iter([("key".to_string(), Value::Bool(true))]);
        let found = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_MAX,
                &root,
                false,
            )
            .await?;
        Ok(found
            .rows
            .iter()
            .filter_map(|row| extract_str(row.get("key")))
            .filter(|k| !k.is_empty())
            .collect())
    }
}

#[async_trait]
impl ModelHooks for NetworkDeviceRoleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        normalize_role_icon_in_write(&mut create_by.data)?;

        if is_missing_str(create_by.data.get("key")) {
            let Some(project_id) = create_by
                .data
                .get("projectId")
                .and_then(relation_id::read)
                .or_else(|| create_by.props.normalized_tenant_id())
            else {
                return Err(DbError::BadData(
                    "Project ID is required to create a network device role.".to_string(),
                ));
            };

            let name = extract_str(create_by.data.get("name")).unwrap_or_default();
            let taken = Self::keys_in_project(ctx, &project_id).await?;
            let key = build_unique_device_role_key(&name, &taken);
            create_by.data.insert("key".to_string(), Value::String(key));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        normalize_role_icon_in_write(&mut update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn device_role_key_derivation_and_dedup_match_node() {
        assert_eq!(derive_device_role_key("PoS Terminal"), "posTerminal");
        assert_eq!(derive_device_role_key("pos-terminal"), "posTerminal");
        assert_eq!(derive_device_role_key("Wireless AP"), "wirelessAP");
        assert_eq!(derive_device_role_key("SD-WAN Edge"), "sdWANEdge");
        assert_eq!(
            derive_device_role_key("wirelessAccessPoint"),
            "wirelessAccessPoint"
        );
        assert_eq!(derive_device_role_key("---"), "role");

        let taken = HashSet::from(["posTerminal".to_string(), "POSTERMINAL2".to_string()]);
        assert_eq!(
            build_unique_device_role_key("PoS Terminal", &taken),
            "posTerminal3"
        );
    }

    #[test]
    fn role_icon_normalization_accepts_known_clears_blank_and_rejects_unknown() {
        let mut row = Map::from_iter([("topologyIcon".to_string(), json!("  Kiosk "))]);
        assert!(normalize_role_icon_in_write(&mut row).is_ok());
        assert_eq!(row.get("topologyIcon"), Some(&json!("kiosk")));

        let mut blank = Map::from_iter([("topologyIcon".to_string(), json!("   "))]);
        assert!(normalize_role_icon_in_write(&mut blank).is_ok());
        assert_eq!(blank.get("topologyIcon"), Some(&Value::Null));

        let mut invalid = Map::from_iter([("topologyIcon".to_string(), json!("spaceship"))]);
        let err = normalize_role_icon_in_write(&mut invalid);
        assert!(
            matches!(err, Err(DbError::BadData(msg)) if msg.contains("is not a device role icon"))
        );
    }
}
