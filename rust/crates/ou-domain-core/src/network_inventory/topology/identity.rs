//! What a neighbour says of itself, read as what it means: the name inside what a Meraki box
//! advertises, the MAC inside the name of a Cisco phone, and whether a text is an address
//! (`NeighborIdentityUtil`).

use crate::network_controller::meraki::normalize_mac;
use ou_model_hooks::js;

/// The longest name that is read: DNS's own limit.
const MAX_NAME: usize = 255;
/// What stands between a Meraki box's model and its name: `MX85 - Front office`.
const MERAKI_SEPARATOR: &str = " - ";
/// What may stand before the model.
const MERAKI_BRAND: &str = "meraki ";
/// How the models of Meraki begin, each followed by a digit.
const MERAKI_FAMILIES: [&str; 11] = [
    "ms", "mr", "mx", "mv", "mg", "mt", "cw", "gr", "gs", "gx", "z",
];
/// How a Cisco phone calls itself: this, then its MAC.
const CISCO_PHONE: &str = "sep";

/// What a Meraki box advertises (`MerakiAdvertisedName`).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct MerakiName {
    /// Its name in the dashboard.
    pub name: String,
    pub model: String,
}

fn is_model(text: &str) -> bool {
    text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// The name and the model a Meraki box advertises in one text (`parseMerakiAdvertisedName`).
pub(super) fn meraki_name(advertised: &str) -> Option<MerakiName> {
    let text = js::trim(js::slice(advertised, MAX_NAME));
    let (lead, name) = text.split_once(MERAKI_SEPARATOR)?;
    let (lead, name) = (js::trim(lead), js::trim(name));
    if name.is_empty() {
        return None;
    }
    let branded = lead
        .get(..MERAKI_BRAND.len())
        .filter(|start| start.eq_ignore_ascii_case(MERAKI_BRAND))
        .and_then(|start| lead.get(start.len()..));
    let model = js::trim(branded.unwrap_or(lead));
    let is_known = branded.is_some() || {
        let model = model.to_ascii_lowercase();
        MERAKI_FAMILIES.iter().any(|family| {
            model
                .strip_prefix(family)
                .is_some_and(|rest| rest.starts_with(|digit: char| digit.is_ascii_digit()))
        })
    };
    (is_known && is_model(model)).then(|| MerakiName {
        name: name.to_string(),
        model: model.to_string(),
    })
}

/// The MAC in the name of a Cisco phone, `SEP0011223344AA` (`getCiscoPhoneMac`).
pub(super) fn cisco_phone_mac(name: &str) -> Option<String> {
    let text = js::trim(js::slice(name, MAX_NAME));
    let mac = text
        .get(..CISCO_PHONE.len())
        .filter(|start| start.eq_ignore_ascii_case(CISCO_PHONE))
        .and_then(|start| text.get(start.len()..))?;
    let is_mac = mac.len() == 12 && mac.bytes().all(|digit| digit.is_ascii_hexdigit());
    normalize_mac(mac).filter(|_| is_mac)
}

/// Whether a text is written like an IPv4 address, whatever its numbers (`IPV4_PATTERN`).
pub(super) fn looks_like_ipv4(text: &str) -> bool {
    let is_number = |part: &str| {
        (1..=3).contains(&part.len()) && part.bytes().all(|digit| digit.is_ascii_digit())
    };
    text.split('.').count() == 4 && text.split('.').all(is_number)
}

/// Whether a text is an IPv4 address (`isIpv4Address`).
pub(super) fn is_ipv4_address(text: &str) -> bool {
    looks_like_ipv4(text)
        && text
            .split('.')
            .all(|number| number.parse::<u16>().is_ok_and(|number| number <= 255))
}
