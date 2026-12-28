//! What a network device does - a router, a switch, a firewall, an access point - by what it says
//! of itself (Node's `NetworkDeviceRoleUtil`).
//!
//! The best evidence is asked first: the product family its model or its description names, then
//! its object identifier, for the makers of one kind of device, then the plain words of its
//! description, then its name. That it runs Linux or a common SNMP agent says no more than that
//! it is a computer, so it comes last. When nothing says, there is no role: a wrong one is worse
//! than none.

use crate::js_pattern::JsPattern;
use ou_model_hooks::js;
use std::sync::LazyLock;

const ROUTER: &str = "router";
const SWITCH: &str = "switch";
const FIREWALL: &str = "firewall";
const ACCESS_POINT: &str = "wirelessAccessPoint";
const LOAD_BALANCER: &str = "loadBalancer";
const SERVER: &str = "server";
const STORAGE: &str = "storage";
const PRINTER: &str = "printer";
const CAMERA: &str = "camera";
const PHONE: &str = "phone";

/// The name OneUptime has for a built-in role (`DEVICE_ROLE_LABELS`).
pub(crate) fn role_label(role: &str) -> Option<&'static str> {
    Some(match role {
        ROUTER => "Router",
        SWITCH => "Switch",
        FIREWALL => "Firewall",
        ACCESS_POINT => "Wireless AP",
        LOAD_BALANCER => "Load balancer",
        SERVER => "Server",
        STORAGE => "Storage",
        PRINTER => "Printer",
        CAMERA => "Camera",
        PHONE => "IP phone",
        "host" => "Host",
        _ => return None,
    })
}

/// What a device says of itself (`DeviceRoleSignals`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DeviceRoleSignals<'a> {
    /// Its system description.
    pub(crate) sys_descr: Option<&'a str>,
    /// Its object identifier.
    pub(crate) sys_object_id: Option<&'a str>,
    /// Who made it.
    pub(crate) vendor: Option<&'a str>,
    /// Its model.
    pub(crate) model: Option<&'a str>,
    /// What a neighbour says of its platform.
    pub(crate) platform: Option<&'a str>,
    /// The name it has in OneUptime.
    pub(crate) name: Option<&'a str>,
    /// The name it gives itself.
    pub(crate) sys_name: Option<&'a str>,
}

/// A role and what tells it: a pattern, and one the maker, the model or the description has to
/// have too, "" for none.
type RoleRule = (&'static str, &'static str, &'static str);

/// Product families (`PRODUCT_RULES`), the most specific first: "Cisco IP Phone 7961" is a phone,
/// and of Cisco's Catalysts a 9800 is a wireless controller and an 8000 a router. A model runs on
/// into its suffix ("C9300L-24P"), so only whole words end at a word's end.
const PRODUCT_RULES: &[RoleRule] = &[
    (
        CAMERA,
        r"\b(?:ip[- ]?camera|network camera|cctv\b|nvr\b|hikvision|dahua|axis [pqmf]\d{4})",
        "",
    ),
    (CAMERA, r"\bmv\d{2}", r"meraki|cisco"),
    (
        PHONE,
        r"\b(?:ip phone|voip phone|desk phone|polycom|yealink|grandstream|snom\b|spa\d{3}|cp-\d{4})",
        "",
    ),
    (
        PRINTER,
        r"\b(?:laserjet|officejet|deskjet|designjet|jetdirect|imagerunner|workcentre|workcenter|bizhub|kyocera|lexmark|mfp\b|multifunction printer)",
        "",
    ),
    (FIREWALL, r"\b(?:fortigate|fortiwifi|forti-gate)", ""),
    (FIREWALL, r"\b(?:palo alto|pan-?os\b|pa-\d{3,4})", ""),
    (
        FIREWALL,
        r"\b(?:adaptive security appliance|cisco asa\b|asa\d{4}|firepower|ftd\b|pix\b)",
        "",
    ),
    (FIREWALL, r"\bsrx ?\d{2,4}|\bsrx\b", ""),
    (
        FIREWALL,
        r"\b(?:sonicwall|watchguard|check ?point|gaia\b|pfsense|opnsense|untangle|barracuda)",
        "",
    ),
    (FIREWALL, r"\bsophos (?:xg|xgs|utm|sg)\b", ""),
    (FIREWALL, r"\bmx\d{2,3}|\bz\d{1,2}\b", "meraki"),
    (
        LOAD_BALANCER,
        r"\b(?:big-?ip|f5 networks|tmos\b|netscaler|citrix adc|a10 thunder|ax\d{4}|loadmaster|avi vantage|haproxy)",
        "",
    ),
    (
        ACCESS_POINT,
        r"\b(?:aironet|air-(?:cap|ap|lap|sap|ct)|wlc\b|wireless lan controller|wireless controller)",
        "",
    ),
    (ACCESS_POINT, r"\b(?:catalyst 98\d{2}|c98\d{2})", ""),
    (
        ACCESS_POINT,
        r"\b(?:unifi ap|uap[- ]|u6-|nanostation|instant ap|iap\b|aruba ap|ap-\d{3}|fortiap|omada|eap\d{3}|cw9\d{3})",
        "",
    ),
    // "AP230, HiveOS 8.2r1" and "AP4000, IQ Engine 10.7r1", but not the switch "SR2024P, HiveOS".
    (
        ACCESS_POINT,
        r"\b(?:u6\+|u7-|uk-ultra)|\b(?:hive)?ap[\w-]*, (?:hiveos|iq engine)",
        "",
    ),
    (ACCESS_POINT, r"\be7\b", "ubiquiti"),
    (ACCESS_POINT, r"\bmr\d{2,3}", "meraki"),
    (ROUTER, r"\b(?:catalyst 8\d{3}|c8\d{3})", ""),
    // Cisco's MDS, which never calls itself a switch.
    (
        SWITCH,
        r"\b(?:nx-os|san-os)\(tm\) m9\d{3}|\bmds ?9\d{3}",
        "",
    ),
    (
        SWITCH,
        r"\b(?:catalyst|nexus|ws-c\d|c9[2345]\d{2}|c1000|c2960|c3[578]\d{2}|me-\d{4})",
        "",
    ),
    (SWITCH, r"\b(?:ex\d{4}|qfx\d{4})", ""),
    (SWITCH, r"\bms\d{2,3}", "meraki"),
    (
        SWITCH,
        r"\b(?:fortiswitch|procurve|powerconnect|force10|dcs-\d{4}|icx\d{4}|edgeswitch|unifi switch|usw-|crs\d{3}|css\d{3}|sg\d{3}|gs\d{3}|jl\d{3}[a-z]|s\d{4}-on|n\d{4}-on)",
        "",
    ),
    (
        ROUTER,
        r"\b(?:isr ?\d{3,4}|isr\b|asr ?\d{3,4}|c11\d{2}|c89\d\b|csr1000v)",
        "",
    ),
    (
        ROUTER,
        r"\b(?:mx\d{2,4}|ptx\d{4}|acx\d{4})",
        "juniper|junos",
    ),
    (
        ROUTER,
        r"\b(?:routeros|mikrotik|ccr\d{4}|rb\d{3,4}|edgerouter|vyos\b|vsr\b)",
        "",
    ),
    (
        STORAGE,
        r"\b(?:netapp|data ontap|isilon|powerstore|powervault|unity xt|synology|qnap|truenas|freenas|pure ?storage|nimble storage|storwize|nas\b|san\b)",
        "",
    ),
    (
        SERVER,
        r"\b(?:esxi|vmware|proxmox|hyper-?v\b|xenserver|idrac\b|ilo\b|integrated lights-out|cimc\b|poweredge|proliant|thinksystem|primergy)",
        "",
    ),
];

/// The plain words of a description (`GENERIC_RULES`).
const GENERIC_RULES: &[RoleRule] = &[
    (
        FIREWALL,
        r"\b(firewall|security appliance|utm appliance)\b",
        "",
    ),
    (
        LOAD_BALANCER,
        r"\b(load ?balancer|application delivery controller)\b",
        "",
    ),
    (ACCESS_POINT, r"\b(access point|wireless|wi-?fi|wlan)\b", ""),
    (PRINTER, r"\b(printer|print server|copier|scanner)\b", ""),
    (CAMERA, r"\bcamera\b", ""),
    (PHONE, r"\b(phone|voip)\b", ""),
    (SWITCH, r"\b(switch|switching)\b", ""),
    (ROUTER, r"\b(router|routing|gateway)\b", ""),
    (STORAGE, r"\b(storage array|storage system|filer)\b", ""),
];

/// A computer's system (`OPERATING_SYSTEM_RULES`).
const OPERATING_SYSTEM_RULES: &[RoleRule] = &[(
    SERVER,
    r"\b(linux|windows|ubuntu|debian|centos|red ?hat|freebsd|solaris|net-snmp|server)\b",
    "",
)];

/// The makers and product lines whose object identifiers are all of one role
/// (`SYS_OBJECT_ID_RULES`).
const OBJECT_ID_RULES: &[(&str, &str)] = &[
    // HP's printers, Lexmark, Canon, Ricoh, Xerox, Epson, Samsung's printers.
    ("1.3.6.1.4.1.11.2.3.9", PRINTER),
    ("1.3.6.1.4.1.641", PRINTER),
    ("1.3.6.1.4.1.1602", PRINTER),
    ("1.3.6.1.4.1.367", PRINTER),
    ("1.3.6.1.4.1.253", PRINTER),
    ("1.3.6.1.4.1.1248", PRINTER),
    ("1.3.6.1.4.1.236", PRINTER),
    // Fortinet, Palo Alto, Check Point, SonicWall, WatchGuard, Sophos.
    ("1.3.6.1.4.1.12356", FIREWALL),
    ("1.3.6.1.4.1.25461", FIREWALL),
    ("1.3.6.1.4.1.2620", FIREWALL),
    ("1.3.6.1.4.1.8741", FIREWALL),
    ("1.3.6.1.4.1.3097", FIREWALL),
    ("1.3.6.1.4.1.2604", FIREWALL),
    // F5, Citrix NetScaler, A10.
    ("1.3.6.1.4.1.3375", LOAD_BALANCER),
    ("1.3.6.1.4.1.5951", LOAD_BALANCER),
    ("1.3.6.1.4.1.22610", LOAD_BALANCER),
    // NetApp.
    ("1.3.6.1.4.1.789", STORAGE),
    // Cambium's and Aruba's access points, Extreme's wireless controllers.
    ("1.3.6.1.4.1.17713.22", ACCESS_POINT),
    ("1.3.6.1.4.1.14823.1.2", ACCESS_POINT),
    ("1.3.6.1.4.1.4329.15", ACCESS_POINT),
    // Arista, Force10, Cambium's cnMatrix, Extreme's EXOS and VOSS.
    ("1.3.6.1.4.1.30065", SWITCH),
    ("1.3.6.1.4.1.6027", SWITCH),
    ("1.3.6.1.4.1.17713.24", SWITCH),
    ("1.3.6.1.4.1.1916.2", SWITCH),
    ("1.3.6.1.4.1.2272", SWITCH),
    // MikroTik.
    ("1.3.6.1.4.1.14988", ROUTER),
];

/// The SNMP agents of computers: Net-SNMP, UCD-SNMP, Microsoft's, VMware's
/// (`GENERIC_AGENT_SYS_OBJECT_ID_RULES`).
const AGENT_OBJECT_ID_RULES: &[(&str, &str)] = &[
    ("1.3.6.1.4.1.8072", SERVER),
    ("1.3.6.1.4.1.2021", SERVER),
    ("1.3.6.1.4.1.311", SERVER),
    ("1.3.6.1.4.1.6876", SERVER),
];

/// What people call a device of each role, alone or with a number after it (`NAME_RULES`).
const NAME_WORDS: &[(&str, &[&str])] = &[
    (ROUTER, &["rtr", "router", "rt", "gw", "gwy", "gateway"]),
    (
        SWITCH,
        &[
            "sw", "swi", "switch", "sws", "dsw", "asw", "csw", "tor", "leaf", "spine",
        ],
    ),
    (FIREWALL, &["fw", "fwl", "firewall", "asa", "ngfw", "utm"]),
    (ACCESS_POINT, &["ap", "wap", "wifi", "wlan", "wlc"]),
    (LOAD_BALANCER, &["lb", "slb", "adc", "vip"]),
    (SERVER, &["srv", "server", "esx", "esxi", "vmhost"]),
    (STORAGE, &["nas", "san", "stor", "storage", "filer"]),
    (CAMERA, &["cam", "camera", "ipcam", "cctv"]),
    (PRINTER, &["prn", "print", "printer", "mfp"]),
    (PHONE, &["phone", "voip", "sip"]),
];

/// Brocade's Fibre Channel switches and directors (`BROCADE_FIBRE_CHANNEL_ARC`).
const BROCADE_FIBRE_CHANNEL_ARC: &str = "1.3.6.1.4.1.1588.2.1.1";
/// Where Cisco's chassis are numbered (`CISCO_CHASSIS_ARC`).
const CISCO_CHASSIS_ARC: &str = "1.3.6.1.4.1.9.12.3.1.3";
/// The MDS 9000 switches and directors among them, IBM's included
/// (`CISCO_MDS_CHASSIS_SYS_OBJECT_IDS`).
const CISCO_MDS_CHASSIS: [u16; 35] = [
    375, 376, 377, 380, 411, 414, 442, 462, 463, 472, 514, 587, 601, 616, 651, 1326, 1327, 1420,
    1491, 1660, 1683, 1894, 1895, 2054, 2055, 2173, 2174, 2175, 2176, 2177, 2257, 2402, 2513, 2514,
    2549,
];

struct Rule {
    role: &'static str,
    pattern: JsPattern,
    maker: Option<JsPattern>,
}

fn compiled(rules: &[RoleRule]) -> Vec<Rule> {
    rules
        .iter()
        .map(|(role, pattern, maker)| Rule {
            role,
            pattern: JsPattern::new(pattern),
            maker: (!maker.is_empty()).then(|| JsPattern::new(maker)),
        })
        .collect()
}

static PRODUCTS: LazyLock<Vec<Rule>> = LazyLock::new(|| compiled(PRODUCT_RULES));
static GENERICS: LazyLock<Vec<Rule>> = LazyLock::new(|| compiled(GENERIC_RULES));
static OPERATING_SYSTEMS: LazyLock<Vec<Rule>> = LazyLock::new(|| compiled(OPERATING_SYSTEM_RULES));

/// In lower case, each run of white space one space (`normalize`).
pub(crate) fn normalized(text: &str) -> String {
    text.to_lowercase()
        .split(js::is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalized_parts(texts: &[Option<&str>]) -> String {
    let joined = texts
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    normalized(&joined)
}

fn first_match(rules: &[Rule], text: &str, maker: &str) -> Option<&'static str> {
    if text.is_empty() {
        return None;
    }
    rules
        .iter()
        .filter(|rule| rule.maker.as_ref().is_none_or(|named| named.is_in(maker)))
        .find(|rule| rule.pattern.is_in(text))
        .map(|rule| rule.role)
}

/// Whether `oid` is `arc` or under it.
pub(crate) fn is_under(oid: &str, arc: &str) -> bool {
    oid.strip_prefix(arc)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

fn role_of_object_id(rules: &[(&str, &'static str)], oid: &str) -> Option<&'static str> {
    rules
        .iter()
        .find(|(arc, _)| is_under(oid, arc))
        .map(|(_, role)| *role)
}

/// A switch of a storage network, which its description seldom says (`isFibreChannelSwitch`). An
/// MDS newer than the list is known by its description, with the products.
fn is_fibre_channel_switch(oid: &str) -> bool {
    is_under(oid, BROCADE_FIBRE_CHANNEL_ARC)
        || oid
            .strip_prefix(CISCO_CHASSIS_ARC)
            .and_then(|rest| rest.strip_prefix('.')?.parse().ok())
            .is_some_and(|model| CISCO_MDS_CHASSIS.contains(&model))
}

/// What a name says, by its whole words: "core-sw-1" is a switch, "swansea" is not
/// (`roleForNameText`).
fn role_of_name(name: &str) -> Option<&'static str> {
    normalized(name)
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find_map(|word| {
            let word = word.trim_end_matches(|c: char| c.is_ascii_digit());
            NAME_WORDS
                .iter()
                .find(|(_, words)| words.contains(&word))
                .map(|(role, _)| *role)
        })
}

/// The role of a device, or none when nothing tells it (`classifyDeviceRole`).
pub(crate) fn classify_device_role(signals: &DeviceRoleSignals<'_>) -> Option<&'static str> {
    let model = normalized_parts(&[signals.model, signals.platform]);
    let sys_descr = normalized(signals.sys_descr.unwrap_or_default());
    let maker = normalized_parts(&[
        signals.vendor,
        signals.model,
        signals.platform,
        signals.sys_descr,
    ]);
    let object_id = js::trim(signals.sys_object_id.unwrap_or_default()).trim_start_matches('.');
    first_match(&PRODUCTS, &model, &maker)
        .or_else(|| first_match(&PRODUCTS, &sys_descr, &maker))
        .or_else(|| is_fibre_channel_switch(object_id).then_some(SWITCH))
        .or_else(|| role_of_object_id(OBJECT_ID_RULES, object_id))
        .or_else(|| first_match(&GENERICS, &sys_descr, &maker))
        .or_else(|| role_of_name(signals.sys_name?))
        .or_else(|| role_of_name(signals.name?))
        .or_else(|| role_of_object_id(AGENT_OBJECT_ID_RULES, object_id))
        .or_else(|| first_match(&OPERATING_SYSTEMS, &sys_descr, &maker))
}

#[cfg(test)]
mod tests;
