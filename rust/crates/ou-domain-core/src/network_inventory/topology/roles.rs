//! How the network map classifies and draws a device's role (`NetworkDeviceRoleCatalog`),
//! delegating core device-role classification to [`crate::network_device_role`].

use crate::network_device_role::{classify_device_role, normalized, DeviceRoleSignals};
use ou_model_hooks::js;
use ou_model_hooks::wave4_defaults_and_checks::NETWORK_DEVICE_ROLE_ICONS;
use regex_automata::meta::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::LazyLock;

/// A role and what a discovered endpoint says of itself that means it.
type EndpointRule = (&'static str, &'static str);

/// The role of a device nothing is known of.
const UNKNOWN: &str = "unknown";

/// Every role the classifier knows (`DEVICE_ROLES_IN_LEGEND_ORDER`).
const ROLES: [&str; 11] = [
    "router",
    "switch",
    "firewall",
    "wirelessAccessPoint",
    "loadBalancer",
    "server",
    "storage",
    "printer",
    "camera",
    "phone",
    "host",
];

/// What people write as the kind of a discovered device, and its maker (`ENDPOINT_RULES`).
const ENDPOINT_RULES: &[EndpointRule] = &[
    (
        "camera",
        r"\b(camera|cam|cctv|nvr|dvr|hikvision|dahua|axis communications)\b",
    ),
    (
        "printer",
        r"\b(printer|print|mfp|copier|scanner|label|zebra|brother|lexmark|kyocera|ricoh|xerox|epson)\b",
    ),
    (
        "phone",
        r"\b(phone|voip|sip|handset|intercom|polycom|yealink|avaya|mitel)\b",
    ),
    (
        "wirelessAccessPoint",
        r"\b(access point|\bap\b|wireless|wi-?fi)\b",
    ),
    ("switch", r"\bswitch\b"),
    ("router", r"\b(router|gateway)\b"),
    ("server", r"\b(server|nas|hypervisor)\b"),
];

struct CompiledEndpointRule {
    role: &'static str,
    pattern: Regex,
}

fn compiled(rules: &[EndpointRule]) -> Vec<CompiledEndpointRule> {
    rules
        .iter()
        .filter_map(|(role, says)| {
            Some(CompiledEndpointRule {
                role,
                pattern: Regex::new(&format!("(?-u){says}")).ok()?,
            })
        })
        .collect()
}

static ENDPOINTS: LazyLock<Vec<CompiledEndpointRule>> = LazyLock::new(|| compiled(ENDPOINT_RULES));

/// What is known of a device or of a neighbour (`DeviceRoleSignals`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Signals<'a> {
    pub sys_descr: Option<&'a str>,
    pub sys_object_id: Option<&'a str>,
    pub vendor: Option<&'a str>,
    pub device_model: Option<&'a str>,
    /// What a neighbour says of its platform.
    pub platform: Option<&'a str>,
    pub name: Option<&'a str>,
    pub sys_name: Option<&'a str>,
}

/// The role of a device or of a neighbour, `unknown` when nothing says one
/// (`classifyDeviceRole`), delegated to [`crate::network_device_role::classify_device_role`].
pub(super) fn role_of_device(known: Signals<'_>) -> &'static str {
    classify_device_role(&DeviceRoleSignals {
        sys_descr: known.sys_descr,
        sys_object_id: known.sys_object_id,
        vendor: known.vendor,
        model: known.device_model,
        platform: known.platform,
        name: known.name,
        sys_name: known.sys_name,
    })
    .unwrap_or(UNKNOWN)
}

/// The role to draw a device as: the one it was given, when that is one the classifier knows,
/// else the one it seems to have (`resolveDeviceRole`).
pub(super) fn role_given_or_seen(given: Option<&str>, known: Signals<'_>) -> &'static str {
    let given = js::trim(given.unwrap_or_default());
    ROLES
        .into_iter()
        .find(|role| role.eq_ignore_ascii_case(given))
        .unwrap_or_else(|| role_of_device(known))
}

/// The role of a discovered device: a host, until what somebody wrote of it, its maker or its
/// name says otherwise (`classifyEndpointRole`).
pub(super) fn role_of_endpoint(
    classification: Option<&str>,
    vendor: Option<&str>,
    name: &str,
) -> &'static str {
    [classification, vendor, Some(name)]
        .into_iter()
        .flatten()
        .find_map(|text| {
            let text = normalized(text);
            if text.is_empty() {
                return None;
            }
            ENDPOINTS
                .iter()
                .find(|rule| rule.pattern.is_match(&text))
                .map(|rule| rule.role)
        })
        .unwrap_or("host")
}

/// A role as the project draws it (`TopologyDeviceRoleInput`).
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[cfg_attr(test, serde(rename_all = "camelCase", default))]
pub(super) struct ConfiguredRole {
    pub id: Option<String>,
    pub key: String,
    pub name: String,
    pub topology_shape: Option<String>,
    pub topology_icon: Option<String>,
    pub is_core_layer: Option<bool>,
    pub is_snmp_walkable: Option<bool>,
}

/// What a node carries of its role as the project draws it, each only when there is one: the
/// page falls back on what it knows of the built-in roles (`TopologyNodeRoleStamp`).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoleStamp {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_shape: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_core_layer_role: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_snmp_walkable_role: Option<bool>,
}

/// The shapes the page can draw (`KNOWN_SHAPES`).
const SHAPES: [&str; 8] = [
    "circle",
    "rounded-square",
    "diamond",
    "triangle",
    "hexagon",
    "tower",
    "cylinder",
    "rect",
];

/// The project's roles by their key, case and the spaces around it aside; of two with one key,
/// the first (`buildDeviceRoleIndex`).
pub(super) struct RoleIndex<'a>(HashMap<String, &'a ConfiguredRole>);

impl<'a> RoleIndex<'a> {
    pub(super) fn of(roles: &'a [ConfiguredRole]) -> Self {
        let mut index = HashMap::new();
        for role in roles {
            let key = role_key(&role.key);
            if !key.is_empty() {
                index.entry(key).or_insert(role);
            }
        }
        Self(index)
    }

    /// How a node is drawn: as the role it was given, else as the one it seems to have, when the
    /// project has one of that key (`stampForRoleKey` of `roleKeyForNode`).
    pub(super) fn stamp(&self, given: Option<&str>, seen: &str) -> RoleStamp {
        let given = role_key(given.unwrap_or_default());
        let key = match (given.is_empty(), seen) {
            (false, _) => given,
            (true, UNKNOWN) => return RoleStamp::default(),
            (true, seen) => role_key(seen),
        };
        let Some(role) = self.0.get(&key) else {
            return RoleStamp::default();
        };
        let icon = role.topology_icon.as_deref().map(role_key);
        RoleStamp {
            role_id: role.id.clone(),
            role_key: Some(role.key.clone()),
            role_label: Some(role.name.clone()).filter(|name| !name.is_empty()),
            role_shape: role
                .topology_shape
                .clone()
                .filter(|shape| SHAPES.contains(&shape.as_str())),
            role_icon: icon.filter(|icon| NETWORK_DEVICE_ROLE_ICONS.contains(&icon.as_str())),
            is_core_layer_role: role.is_core_layer,
            is_snmp_walkable_role: role.is_snmp_walkable,
        }
    }
}

fn role_key(key: &str) -> String {
    js::trim(key).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_is_one() {
        assert_eq!(compiled(ENDPOINT_RULES).len(), ENDPOINT_RULES.len());
    }
}
