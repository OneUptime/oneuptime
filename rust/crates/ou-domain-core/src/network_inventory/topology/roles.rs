//! What a device on the network map does - a router, a switch, a printer - worked out of what it
//! answers and what it is called (`NetworkDeviceRoleUtil`), and how the project draws that role
//! (`NetworkDeviceRoleCatalog`).
//!
//! Nothing in SNMP names a role. What is known of a device does, in a strict order: the product
//! family in its model or its description, the arc of its object identifier where a maker makes
//! one kind of device, the generic words of its description, its host name, and last a
//! general-purpose operating system. The first answer wins; where nothing answers the role is
//! unknown, and the map draws it so rather than guess.

use ou_model_hooks::js;
use ou_model_hooks::wave4_defaults_and_checks::NETWORK_DEVICE_ROLE_ICONS;
use regex_automata::meta::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::LazyLock;

/// A role, what a device says of itself that means it, and the maker it holds for, if one.
type Rule = (&'static str, &'static str, Option<&'static str>);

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

/// Brocade's Fibre Channel switches and directors (`BROCADE_FIBRE_CHANNEL_ARC`).
const BROCADE_FIBRE_CHANNEL_ARC: &str = "1.3.6.1.4.1.1588.2.1.1";
/// The arc of Cisco's chassis, Nexus and Catalyst ones too (`CISCO_CHASSIS_ARC`).
const CISCO_CHASSIS_ARC: &str = "1.3.6.1.4.1.9.12.3.1.3.";
/// The chassis under it that are MDS 9000, which are Fibre Channel switches
/// (`CISCO_MDS_CHASSIS_SYS_OBJECT_IDS`).
const CISCO_MDS_CHASSIS: [u32; 35] = [
    375, 376, 377, 380, 411, 414, 442, 462, 463, 472, 514, 587, 601, 616, 651, 1326, 1327, 1420,
    1491, 1660, 1683, 1894, 1895, 2054, 2055, 2173, 2174, 2175, 2176, 2177, 2257, 2402, 2513, 2514,
    2549,
];
/// What a newer MDS than those says of itself (`MDS_SYS_DESCR`).
const MDS_DESCRIPTION: &[Rule] = &[("switch", r"\b(?:nx-os|san-os)\(tm\) m9\d{3}", None)];

/// Named product families, the most specific first: the first match wins (`PRODUCT_RULES`).
const PRODUCT_RULES: &[Rule] = &[
    (
        "camera",
        r"\b(?:ip[- ]?camera|network camera|cctv\b|nvr\b|hikvision|dahua|axis [pqmf]\d{4})",
        None,
    ),
    ("camera", r"\bmv\d{2}", Some(r"meraki|cisco")),
    (
        "phone",
        r"\b(?:ip phone|voip phone|desk phone|polycom|yealink|grandstream|snom\b|spa\d{3}|cp-\d{4})",
        None,
    ),
    (
        "printer",
        r"\b(?:laserjet|officejet|deskjet|designjet|jetdirect|imagerunner|workcentre|workcenter|bizhub|kyocera|lexmark|mfp\b|multifunction printer)",
        None,
    ),
    ("firewall", r"\b(?:fortigate|fortiwifi|forti-gate)", None),
    ("firewall", r"\b(?:palo alto|pan-?os\b|pa-\d{3,4})", None),
    (
        "firewall",
        r"\b(?:adaptive security appliance|cisco asa\b|asa\d{4}|firepower|ftd\b|pix\b)",
        None,
    ),
    ("firewall", r"\bsrx ?\d{2,4}|\bsrx\b", None),
    (
        "firewall",
        r"\b(?:sonicwall|watchguard|check ?point|gaia\b|pfsense|opnsense|untangle|barracuda)",
        None,
    ),
    ("firewall", r"\bsophos (?:xg|xgs|utm|sg)\b", None),
    ("firewall", r"\bmx\d{2,3}|\bz\d{1,2}\b", Some(r"meraki")),
    (
        "loadBalancer",
        r"\b(?:big-?ip|f5 networks|tmos\b|netscaler|citrix adc|a10 thunder|ax\d{4}|loadmaster|avi vantage|haproxy)",
        None,
    ),
    (
        "wirelessAccessPoint",
        r"\b(?:aironet|air-(?:cap|ap|lap|sap|ct)|wlc\b|wireless lan controller|wireless controller)",
        None,
    ),
    (
        "wirelessAccessPoint",
        r"\b(?:catalyst 98\d{2}|c98\d{2})",
        None,
    ),
    (
        "wirelessAccessPoint",
        r"\b(?:unifi ap|uap[- ]|u6-|nanostation|instant ap|iap\b|aruba ap|ap-\d{3}|fortiap|omada|eap\d{3}|cw9\d{3})",
        None,
    ),
    (
        "wirelessAccessPoint",
        r"\b(?:u6\+|u7-|uk-ultra)|(?u:^|[^0-9A-Za-z_-])[\w-]*\b(?:hive)?ap[\w-]*, (?:hiveos|iq engine)",
        None,
    ),
    ("wirelessAccessPoint", r"\be7\b", Some(r"ubiquiti")),
    ("wirelessAccessPoint", r"\bmr\d{2,3}", Some(r"meraki")),
    ("router", r"\b(?:catalyst 8\d{3}|c8\d{3})", None),
    (
        "switch",
        r"\b(?:nx-os|san-os)\(tm\) m9\d{3}|\bmds ?9\d{3}",
        None,
    ),
    (
        "switch",
        r"\b(?:catalyst|nexus|ws-c\d|c9[2345]\d{2}|c1000|c2960|c3[578]\d{2}|me-\d{4})",
        None,
    ),
    ("switch", r"\b(?:ex\d{4}|qfx\d{4})", None),
    ("switch", r"\bms\d{2,3}", Some(r"meraki")),
    (
        "switch",
        r"\b(?:fortiswitch|procurve|powerconnect|force10|dcs-\d{4}|icx\d{4}|edgeswitch|unifi switch|usw-|crs\d{3}|css\d{3}|sg\d{3}|gs\d{3}|jl\d{3}[a-z]|s\d{4}-on|n\d{4}-on)",
        None,
    ),
    (
        "router",
        r"\b(?:isr ?\d{3,4}|isr\b|asr ?\d{3,4}|c11\d{2}|c89\d\b|csr1000v)",
        None,
    ),
    (
        "router",
        r"\b(?:mx\d{2,4}|ptx\d{4}|acx\d{4})",
        Some(r"juniper|junos"),
    ),
    (
        "router",
        r"\b(?:routeros|mikrotik|ccr\d{4}|rb\d{3,4}|edgerouter|vyos\b|vsr\b)",
        None,
    ),
    (
        "storage",
        r"\b(?:netapp|data ontap|isilon|powerstore|powervault|unity xt|synology|qnap|truenas|freenas|pure ?storage|nimble storage|storwize|nas\b|san\b)",
        None,
    ),
    (
        "server",
        r"\b(?:esxi|vmware|proxmox|hyper-?v\b|xenserver|idrac\b|ilo\b|integrated lights-out|cimc\b|poweredge|proliant|thinksystem|primergy)",
        None,
    ),
];

/// The generic words of a system description, when no product family matched (`GENERIC_RULES`).
const GENERIC_RULES: &[Rule] = &[
    (
        "firewall",
        r"\b(firewall|security appliance|utm appliance)\b",
        None,
    ),
    (
        "loadBalancer",
        r"\b(load ?balancer|application delivery controller)\b",
        None,
    ),
    (
        "wirelessAccessPoint",
        r"\b(access point|wireless|wi-?fi|wlan)\b",
        None,
    ),
    (
        "printer",
        r"\b(printer|print server|copier|scanner)\b",
        None,
    ),
    ("camera", r"\bcamera\b", None),
    ("phone", r"\b(phone|voip)\b", None),
    ("switch", r"\b(switch|switching)\b", None),
    ("router", r"\b(router|routing|gateway)\b", None),
    ("storage", r"\b(storage array|storage system|filer)\b", None),
];

/// A general-purpose operating system: a computer, unless its name says otherwise (`OPERATING_SYSTEM_RULES`).
const OPERATING_SYSTEM_RULES: &[Rule] = &[(
    "server",
    r"\b(linux|windows|ubuntu|debian|centos|red ?hat|freebsd|solaris|net-snmp|\bserver\b)\b",
    None,
)];

/// Naming conventions, matched on whole words of a host name (`NAME_RULES`).
const NAME_RULES: &[Rule] = &[
    ("router", r"^(rtr|router|rt|gw|gwy|gateway)\d*$", None),
    (
        "switch",
        r"^(sw|swi|switch|sws|dsw|asw|csw|tor|leaf|spine)\d*$",
        None,
    ),
    ("firewall", r"^(fw|fwl|firewall|asa|ngfw|utm)\d*$", None),
    ("wirelessAccessPoint", r"^(ap|wap|wifi|wlan|wlc)\d*$", None),
    ("loadBalancer", r"^(lb|slb|adc|vip)\d*$", None),
    ("server", r"^(srv|server|esx|esxi|vmhost)\d*$", None),
    ("storage", r"^(nas|san|stor|storage|filer)\d*$", None),
    ("camera", r"^(cam|camera|ipcam|cctv)\d*$", None),
    ("printer", r"^(prn|print|printer|mfp)\d*$", None),
    ("phone", r"^(phone|voip|sip)\d*$", None),
];

/// What people write as the kind of a discovered device, and its maker (`ENDPOINT_RULES`).
const ENDPOINT_RULES: &[Rule] = &[
    (
        "camera",
        r"\b(camera|cam|cctv|nvr|dvr|hikvision|dahua|axis communications)\b",
        None,
    ),
    (
        "printer",
        r"\b(printer|print|mfp|copier|scanner|label|zebra|brother|lexmark|kyocera|ricoh|xerox|epson)\b",
        None,
    ),
    (
        "phone",
        r"\b(phone|voip|sip|handset|intercom|polycom|yealink|avaya|mitel)\b",
        None,
    ),
    (
        "wirelessAccessPoint",
        r"\b(access point|\bap\b|wireless|wi-?fi)\b",
        None,
    ),
    ("switch", r"\bswitch\b", None),
    ("router", r"\b(router|gateway)\b", None),
    ("server", r"\b(server|nas|hypervisor)\b", None),
];

/// Makers of one kind of device, by the arc of their object identifiers (`SYS_OBJECT_ID_RULES`).
const SYS_OBJECT_ID_RULES: &[(&str, &str)] = &[
    ("1.3.6.1.4.1.11.2.3.9", "printer"),
    ("1.3.6.1.4.1.641", "printer"),
    ("1.3.6.1.4.1.1602", "printer"),
    ("1.3.6.1.4.1.367", "printer"),
    ("1.3.6.1.4.1.253", "printer"),
    ("1.3.6.1.4.1.1248", "printer"),
    ("1.3.6.1.4.1.236", "printer"),
    ("1.3.6.1.4.1.12356", "firewall"),
    ("1.3.6.1.4.1.25461", "firewall"),
    ("1.3.6.1.4.1.2620", "firewall"),
    ("1.3.6.1.4.1.8741", "firewall"),
    ("1.3.6.1.4.1.3097", "firewall"),
    ("1.3.6.1.4.1.2604", "firewall"),
    ("1.3.6.1.4.1.3375", "loadBalancer"),
    ("1.3.6.1.4.1.5951", "loadBalancer"),
    ("1.3.6.1.4.1.22610", "loadBalancer"),
    ("1.3.6.1.4.1.789", "storage"),
    ("1.3.6.1.4.1.17713.22", "wirelessAccessPoint"),
    ("1.3.6.1.4.1.14823.1.2", "wirelessAccessPoint"),
    ("1.3.6.1.4.1.4329.15", "wirelessAccessPoint"),
    (BROCADE_FIBRE_CHANNEL_ARC, "switch"),
    ("1.3.6.1.4.1.30065", "switch"),
    ("1.3.6.1.4.1.6027", "switch"),
    ("1.3.6.1.4.1.17713.24", "switch"),
    ("1.3.6.1.4.1.1916.2", "switch"),
    ("1.3.6.1.4.1.2272", "switch"),
    ("1.3.6.1.4.1.14988", "router"),
];

/// The arcs of SNMP agents: they name the software that answers, not the device (`GENERIC_AGENT_SYS_OBJECT_ID_RULES`).
const GENERIC_AGENT_SYS_OBJECT_ID_RULES: &[(&str, &str)] = &[
    ("1.3.6.1.4.1.8072", "server"),
    ("1.3.6.1.4.1.2021", "server"),
    ("1.3.6.1.4.1.311", "server"),
    ("1.3.6.1.4.1.6876", "server"),
];

struct CompiledRule {
    role: &'static str,
    pattern: Regex,
    maker: Option<Regex>,
}

/// The rules, each pattern with JavaScript's `\b`, `\d` and `\w`: those of ASCII.
fn compiled(rules: &[Rule]) -> Vec<CompiledRule> {
    let pattern = |text: &str| Regex::new(&format!("(?-u){text}")).ok();
    rules
        .iter()
        .filter_map(|(role, says, maker)| {
            Some(CompiledRule {
                role,
                pattern: pattern(says)?,
                maker: match maker {
                    Some(maker) => Some(pattern(maker)?),
                    None => None,
                },
            })
        })
        .collect()
}

struct Rules {
    products: Vec<CompiledRule>,
    generic: Vec<CompiledRule>,
    operating_systems: Vec<CompiledRule>,
    names: Vec<CompiledRule>,
    endpoints: Vec<CompiledRule>,
    mds: Vec<CompiledRule>,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| Rules {
    products: compiled(PRODUCT_RULES),
    generic: compiled(GENERIC_RULES),
    operating_systems: compiled(OPERATING_SYSTEM_RULES),
    names: compiled(NAME_RULES),
    endpoints: compiled(ENDPOINT_RULES),
    mds: compiled(MDS_DESCRIPTION),
});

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

/// The texts that are there, in lower case, each run of spaces one space (`normalize`).
fn plain(texts: &[Option<&str>]) -> String {
    let text = texts
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    text.to_lowercase()
        .split(js::is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn first_match(rules: &[CompiledRule], text: &str, maker: &str) -> Option<&'static str> {
    if text.is_empty() {
        return None;
    }
    rules
        .iter()
        .find(|rule| {
            rule.maker
                .as_ref()
                .is_none_or(|wanted| wanted.is_match(maker))
                && rule.pattern.is_match(text)
        })
        .map(|rule| rule.role)
}

fn is_under(object_id: &str, arc: &str) -> bool {
    object_id
        .strip_prefix(arc)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

fn role_of_object_id(
    object_id: Option<&str>,
    arcs: &[(&'static str, &'static str)],
) -> Option<&'static str> {
    let text = plain(&[object_id]);
    let object_id = text.trim_start_matches('.');
    arcs.iter()
        .find(|(arc, _)| is_under(object_id, arc))
        .map(|(_, role)| *role)
}

/// The role a host name says, by its words: `core-sw-1` is a switch, `swan` is not.
fn role_of_name(name: Option<&str>) -> Option<&'static str> {
    plain(&[name])
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .find_map(|word| first_match(&RULES.names, word, ""))
}

/// Whether a device is a Fibre Channel switch, by its object identifier or, for an MDS newer than
/// the known ones, by its description (`isFibreChannelSwitch`).
fn is_fibre_channel_switch(object_id: Option<&str>, sys_descr: &str) -> bool {
    let trimmed = js::trim(object_id.unwrap_or_default());
    let object_id = trimmed.strip_prefix('.').unwrap_or(trimmed);
    let chassis = object_id.strip_prefix(CISCO_CHASSIS_ARC);
    is_under(object_id, BROCADE_FIBRE_CHANNEL_ARC)
        || CISCO_MDS_CHASSIS
            .iter()
            .any(|model| chassis == Some(model.to_string().as_str()))
        || (object_id.starts_with("1.3.6.1.4.1.9.")
            && first_match(&RULES.mds, sys_descr, "").is_some())
}

/// The role of a device or of a neighbour, `unknown` when nothing says one
/// (`classifyDeviceRole`).
pub(super) fn role_of_device(known: Signals<'_>) -> &'static str {
    let model = plain(&[known.device_model, known.platform]);
    let sys_descr = plain(&[known.sys_descr]);
    // The maker is often only named in the description or in the platform.
    let maker = plain(&[
        known.vendor,
        known.device_model,
        known.platform,
        known.sys_descr,
    ]);
    first_match(&RULES.products, &model, &maker)
        .or_else(|| first_match(&RULES.products, &sys_descr, &maker))
        .or_else(|| is_fibre_channel_switch(known.sys_object_id, &sys_descr).then_some("switch"))
        .or_else(|| role_of_object_id(known.sys_object_id, SYS_OBJECT_ID_RULES))
        .or_else(|| first_match(&RULES.generic, &sys_descr, &maker))
        .or_else(|| role_of_name(known.sys_name))
        .or_else(|| role_of_name(known.name))
        .or_else(|| role_of_object_id(known.sys_object_id, GENERIC_AGENT_SYS_OBJECT_ID_RULES))
        .or_else(|| first_match(&RULES.operating_systems, &sys_descr, &maker))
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
        .find_map(|text| first_match(&RULES.endpoints, &plain(&[text]), ""))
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
        for rules in [
            PRODUCT_RULES,
            GENERIC_RULES,
            OPERATING_SYSTEM_RULES,
            NAME_RULES,
            ENDPOINT_RULES,
            MDS_DESCRIPTION,
        ] {
            assert_eq!(compiled(rules).len(), rules.len());
        }
    }
}
