//! The standard SNMP traps, as network events (`SnmpTrapEvent.ts`).
//!
//! A link going down reaches OneUptime twice from most devices: as a syslog line in the
//! vendor's own words, and as the linkDown trap every SNMP agent sends. Both are the same
//! event, so the trap is stored under the same name - `event.name` = `interface.down` - and a
//! search, a monitor or a dashboard built on the event finds it either way.
//!
//! Only the traps RFC 3418 and RFC 2863 define for every agent are read here. A vendor's own
//! traps say what they mean in their varbinds, in words only that vendor knows; they are stored
//! as before, and alerted on with the trap criteria of a Network Device monitor.
//!
//! A trap is read as the probe posts it: `trapOid`, and `varbinds` of `{ oid, value }`.

use crate::attribute::{
    NetworkEventAttribute as A, MAX_NETWORK_EVENT_SUBJECT_LENGTH, NETWORK_EVENT_DOMAIN,
};
use crate::event_type::NetworkEventType;
use crate::log::network_event_class_attributes;
use crate::rmon_alarm::RmonAlarm;
use crate::text::{js_prefix, js_trim};
use serde_json::{Map, Value};

// snmpTraps (1.3.6.1.6.3.1.1.5), RFC 3418 and RFC 2863.
const COLD_START: &str = "1.3.6.1.6.3.1.1.5.1";
const WARM_START: &str = "1.3.6.1.6.3.1.1.5.2";
const LINK_DOWN: &str = "1.3.6.1.6.3.1.1.5.3";
const LINK_UP: &str = "1.3.6.1.6.3.1.1.5.4";

// IF-MIB columns a link trap may carry.
const IF_INDEX: &str = "1.3.6.1.2.1.2.2.1.1";
const IF_DESCR: &str = "1.3.6.1.2.1.2.2.1.2";
const IF_NAME: &str = "1.3.6.1.2.1.31.1.1.1.1";

/// The largest interface index there is: a positive 32-bit integer (InterfaceIndex, RFC 2863).
pub const MAX_INTERFACE_INDEX: u32 = 2_147_483_647;

pub(crate) fn without_leading_dot(oid: &str) -> &str {
    oid.strip_prefix('.').unwrap_or(oid)
}

/// `String(value ?? "")`, as JavaScript writes a varbind's value.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Array(items) => items
            .iter()
            .map(js_string)
            .collect::<Vec<String>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// The OID of a trap, without the dot some agents begin it with.
pub(crate) fn trap_oid_of(trap: &Value) -> Option<&str> {
    let oid = trap.get("trapOid").and_then(Value::as_str)?;
    Some(without_leading_dot(js_trim(oid)))
}

pub(crate) fn varbinds_of(trap: &Value) -> &[Value] {
    trap.get("varbinds")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The first non-empty value of a varbind of `column`, with an index or without one, trimmed and
/// cut to the length a subject may have; empty when there is none.
pub(crate) fn value_of(varbinds: &[Value], column: &str) -> String {
    for varbind in varbinds {
        let Some(oid) = varbind.get("oid").and_then(Value::as_str) else {
            continue;
        };
        let index = without_leading_dot(js_trim(oid)).strip_prefix(column);
        if !index.is_some_and(|index| index.is_empty() || index.starts_with('.')) {
            continue;
        }
        let value = js_string(varbind.get("value").unwrap_or(&Value::Null));
        let value = js_trim(&value);
        if !value.is_empty() {
            return js_prefix(value, MAX_NETWORK_EVENT_SUBJECT_LENGTH).to_string();
        }
    }
    String::new()
}

/// The event a standard trap is, or `None` for any other trap.
pub fn snmp_trap_event(trap: &Value) -> Option<NetworkEventType> {
    match trap_oid_of(trap)? {
        LINK_DOWN => Some(NetworkEventType::InterfaceDown),
        LINK_UP => Some(NetworkEventType::InterfaceUp),
        COLD_START | WARM_START => Some(NetworkEventType::DeviceReboot),
        _ => None,
    }
}

fn is_link_event(event: Option<NetworkEventType>) -> bool {
    matches!(
        event,
        Some(NetworkEventType::InterfaceDown | NetworkEventType::InterfaceUp)
    )
}

/// The name a link trap gives its interface itself: ifName, else ifDescr.
fn named_interface_of(varbinds: &[Value]) -> String {
    let name = value_of(varbinds, IF_NAME);
    if name.is_empty() {
        value_of(varbinds, IF_DESCR)
    } else {
        name
    }
}

/// The trap's ifIndex, when it is an interface index.
fn index_of(varbinds: &[Value]) -> Option<u32> {
    interface_index(&value_of(varbinds, IF_INDEX))
}

/// `text` as an interface index (`^[1-9]\d{0,9}$`, at most [`MAX_INTERFACE_INDEX`]).
pub(crate) fn interface_index(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    let well_formed = (1..=10).contains(&bytes.len())
        && bytes.iter().all(u8::is_ascii_digit)
        && bytes.first() != Some(&b'0');
    if !well_formed {
        return None;
    }
    text.parse::<u32>()
        .ok()
        .filter(|index| *index <= MAX_INTERFACE_INDEX)
}

fn known_name(known: Option<&str>) -> String {
    known.map_or_else(String::new, |name| {
        js_prefix(js_trim(name), MAX_NETWORK_EVENT_SUBJECT_LENGTH).to_string()
    })
}

/// The interface any trap names through IF-MIB varbinds - a link trap, or a vendor's own
/// (Cisco's cieLinkDown carries ifIndex and ifName): the name it carries (ifName, else
/// ifDescr), else the name the caller found for its index, else `ifIndex N`. For an RMON alarm
/// the port of its counter: the name found for it, else what the alarm itself tells. Empty for a
/// trap that names no interface. What an alert's title says for `{{trapInterface}}`
/// (`getSnmpTrapInterfaceLabel`).
pub fn snmp_trap_interface_label(trap: &Value, known: Option<&str>) -> String {
    let known = known_name(known);
    if let Some(alarm) = RmonAlarm::of(trap) {
        let named = Some(known.clone()).filter(|name| !name.is_empty());
        if let Some(name) = named.or_else(|| alarm.unnamed_interface()) {
            return name;
        }
    }
    let varbinds = varbinds_of(trap);
    let named = named_interface_of(varbinds);
    if !named.is_empty() {
        return named;
    }
    if !known.is_empty() {
        return known;
    }
    index_of(varbinds).map_or_else(String::new, |index| format!("ifIndex {index}"))
}

/// [`snmp_trap_interface_label`] of a trap on which its receiver has noted the name that the walk
/// of its device gave the interface (`interfaceName`).
pub fn noted_trap_interface(trap: &Value) -> String {
    let noted = trap.get("interfaceName").and_then(Value::as_str);
    snmp_trap_interface_label(trap, noted)
}

/// The index of the interface a trap is about, when the index is all the trap says of it: a link
/// trap's - what RFC 2863 requires, and all most agents send - or that of the counter an RMON
/// alarm watches. The caller that knows the device's interfaces looks its name up, so the event
/// reads `GigabitEthernet0/1` and not `ifIndex 10101`. `None` for any other trap, and for a link
/// trap that names its interface (`getSnmpTrapInterfaceIndex`).
pub fn snmp_trap_interface_index(trap: &Value) -> Option<u32> {
    if let Some(alarm) = RmonAlarm::of(trap) {
        return alarm.interface_index;
    }
    if !is_link_event(snmp_trap_event(trap)) {
        return None;
    }
    let varbinds = varbinds_of(trap);
    if !named_interface_of(varbinds).is_empty() {
        return None;
    }
    index_of(varbinds)
}

/// The attributes that make a standard trap a network event, or none for any other trap
/// (`getSnmpTrapEventAttributes`).
///
/// The interface of a link trap is, in order: the name the trap carries (ifName, else
/// ifDescr), `known_interface_name` (the name the caller found for its index), and
/// `ifIndex N` when nobody knows a name for it.
pub fn snmp_trap_event_attributes(
    trap: &Value,
    known_interface_name: Option<&str>,
) -> Map<String, Value> {
    let mut attributes = Map::new();
    let event = snmp_trap_event(trap);
    let Some(event_type) = event else {
        return attributes;
    };

    attributes.insert(
        A::Domain.key().to_string(),
        Value::String(NETWORK_EVENT_DOMAIN.to_string()),
    );
    attributes.insert(
        A::Name.key().to_string(),
        Value::String(event_type.as_str().to_string()),
    );
    for (key, value) in network_event_class_attributes(event_type.as_str()) {
        attributes.insert(key.to_string(), Value::String(value.to_string()));
    }

    if is_link_event(event) {
        let varbinds = varbinds_of(trap);
        let mut interface_name = named_interface_of(varbinds);
        if interface_name.is_empty() {
            interface_name = known_name(known_interface_name);
        }
        if interface_name.is_empty() {
            let index = value_of(varbinds, IF_INDEX);
            if !index.is_empty() {
                interface_name = format!("ifIndex {index}");
            }
        }
        if !interface_name.is_empty() {
            attributes.insert(
                A::InterfaceName.key().to_string(),
                Value::String(interface_name),
            );
        }
    }

    attributes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_type::NetworkEventKind;
    use serde_json::json;

    const AUTHENTICATION_FAILURE: &str = "1.3.6.1.6.3.1.1.5.5";
    const IF_INDEX_COLUMN: &str = "1.3.6.1.2.1.2.2.1.1";
    const IF_DESCR_COLUMN: &str = "1.3.6.1.2.1.2.2.1.2";
    const IF_ADMIN_STATUS: &str = "1.3.6.1.2.1.2.2.1.7";
    const IF_OPER_STATUS: &str = "1.3.6.1.2.1.2.2.1.8";
    const IF_NAME_COLUMN: &str = "1.3.6.1.2.1.31.1.1.1.1";

    fn trap(oid: &str, varbinds: Value) -> Value {
        json!({ "trapOid": oid, "varbinds": varbinds })
    }

    // What RFC 2863 requires of a link trap: the index and the two statuses.
    fn link_varbinds(index: u32) -> Value {
        json!([
            { "oid": format!("{IF_INDEX_COLUMN}.{index}"), "value": index.to_string() },
            { "oid": format!("{IF_ADMIN_STATUS}.{index}"), "value": "1" },
            { "oid": format!("{IF_OPER_STATUS}.{index}"), "value": "2" },
        ])
    }

    fn interface_of(trap: &Value, known: Option<&str>) -> Option<String> {
        snmp_trap_event_attributes(trap, known)
            .get("network.interface.name")
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    #[test]
    fn link_down_and_link_up_are_interface_down_and_up() {
        assert_eq!(
            Value::Object(snmp_trap_event_attributes(
                &trap(LINK_DOWN, link_varbinds(7)),
                None
            )),
            json!({
                "event.domain": "network",
                "event.name": "interface.down",
                "event.kind": "problem",
                "event.category": "interface",
                "network.interface.name": "ifIndex 7"
            })
        );
        let up = snmp_trap_event_attributes(&trap(LINK_UP, link_varbinds(7)), Some("Gi0/7"));
        assert_eq!(up["event.name"], "interface.up");
        assert_eq!(up["event.kind"], "recovery");
        assert_eq!(up["network.interface.name"], "Gi0/7");
    }

    #[test]
    fn cold_start_and_warm_start_are_both_a_reboot() {
        let reboot = json!({
            "event.domain": "network",
            "event.name": "device.reboot",
            "event.kind": "problem",
            "event.category": "device"
        });
        for oid in [COLD_START, WARM_START] {
            assert_eq!(
                Value::Object(snmp_trap_event_attributes(
                    &trap(oid, link_varbinds(1)),
                    Some("x")
                )),
                reboot
            );
        }
    }

    #[test]
    fn link_up_clears_link_down() {
        assert_eq!(
            NetworkEventType::InterfaceDown.definition().cleared_by,
            Some(NetworkEventType::InterfaceUp)
        );
        assert_eq!(
            NetworkEventType::InterfaceUp.kind(),
            NetworkEventKind::Recovery
        );
    }

    #[test]
    fn an_oid_with_a_leading_dot_or_spaces_is_the_same_trap() {
        for oid in [
            format!(".{LINK_DOWN}"),
            format!("  {LINK_DOWN} "),
            format!(" .{LINK_DOWN}"),
        ] {
            assert_eq!(
                snmp_trap_event(&trap(&oid, json!([]))),
                Some(NetworkEventType::InterfaceDown),
                "{oid}"
            );
        }
    }

    #[test]
    fn any_other_trap_is_no_event() {
        for oid in [
            AUTHENTICATION_FAILURE,
            "1.3.6.1.4.1.9.9.41.2.0.1",
            "1.3.6.1.6.3.1.1.5.3.1",
            "1.3.6.1.6.3.1.1.5",
            "",
        ] {
            assert!(snmp_trap_event_attributes(&trap(oid, link_varbinds(1)), None).is_empty());
        }
        for not_a_trap in [json!(null), json!("x"), json!({}), json!({ "trapOid": 3 })] {
            assert!(snmp_trap_event_attributes(&not_a_trap, None).is_empty());
        }
    }

    #[test]
    fn the_interface_is_ifname_else_ifdescr_else_the_known_name_else_its_index() {
        let with_name = trap(
            LINK_DOWN,
            json!([
                { "oid": format!("{IF_INDEX_COLUMN}.7"), "value": "7" },
                { "oid": format!("{IF_DESCR_COLUMN}.7"), "value": "GigabitEthernet0/7" },
                { "oid": format!("{IF_NAME_COLUMN}.7"), "value": "Gi0/7" },
            ]),
        );
        assert_eq!(
            interface_of(&with_name, Some("known")).as_deref(),
            Some("Gi0/7")
        );
        let with_descr = trap(
            LINK_DOWN,
            json!([{ "oid": format!("{IF_DESCR_COLUMN}.7"), "value": "GigabitEthernet0/7" }]),
        );
        assert_eq!(
            interface_of(&with_descr, Some("known")).as_deref(),
            Some("GigabitEthernet0/7")
        );
        assert_eq!(
            interface_of(&trap(LINK_DOWN, link_varbinds(7)), Some("  Gi0/7 ")).as_deref(),
            Some("Gi0/7")
        );
        assert_eq!(
            interface_of(&trap(LINK_DOWN, link_varbinds(7)), None).as_deref(),
            Some("ifIndex 7")
        );
        assert_eq!(interface_of(&trap(LINK_DOWN, json!([])), None), None);
        // A reboot has no interface, whatever its varbinds or the caller say.
        assert_eq!(
            interface_of(&trap(COLD_START, link_varbinds(7)), Some("Gi0/7")),
            None
        );
    }

    #[test]
    fn varbind_oids_with_a_leading_dot_and_padded_values_are_read_the_same() {
        let padded = trap(
            LINK_DOWN,
            json!([{ "oid": format!(" .{IF_NAME_COLUMN}.7 "), "value": "  ether7 " }]),
        );
        assert_eq!(interface_of(&padded, None).as_deref(), Some("ether7"));
    }

    #[test]
    fn another_column_that_only_starts_like_one_of_these_is_not_it() {
        // ifType is 1.3.6.1.2.1.2.2.1.3; ifAlias is 1.3.6.1.2.1.31.1.1.1.18.
        let others = trap(
            LINK_DOWN,
            json!([
                { "oid": "1.3.6.1.2.1.2.2.1.3.7", "value": "6" },
                { "oid": "1.3.6.1.2.1.31.1.1.1.18.7", "value": "Uplink to core" },
                { "oid": "1.3.6.1.2.1.2.2.1.10.7", "value": "999" },
                { "oid": "1.3.6.1.2.1.2.2.1.22.7", "value": "0.0" },
            ]),
        );
        assert_eq!(interface_of(&others, None), None);
    }

    #[test]
    fn an_empty_name_falls_through_and_a_long_one_is_cut() {
        let empty_names = trap(
            LINK_DOWN,
            json!([
                { "oid": format!("{IF_NAME_COLUMN}.7"), "value": "   " },
                { "oid": format!("{IF_DESCR_COLUMN}.7"), "value": "" },
                { "oid": format!("{IF_INDEX_COLUMN}.7"), "value": "7" },
            ]),
        );
        assert_eq!(
            interface_of(&empty_names, None).as_deref(),
            Some("ifIndex 7")
        );
        let long = trap(
            LINK_DOWN,
            json!([{ "oid": format!("{IF_NAME_COLUMN}.7"), "value": "x".repeat(5000) }]),
        );
        assert_eq!(interface_of(&long, None).map(|name| name.len()), Some(256));
        let long_known = "y".repeat(5000);
        assert_eq!(
            interface_of(&trap(LINK_DOWN, link_varbinds(7)), Some(&long_known)).map(|n| n.len()),
            Some(256)
        );
    }

    #[test]
    fn varbinds_that_are_not_varbinds_are_skipped() {
        let odd = trap(
            LINK_DOWN,
            json!([
                null,
                "text",
                { "oid": 5, "value": "x" },
                { "value": "no oid" },
                { "oid": format!("{IF_NAME_COLUMN}.7"), "value": null },
                { "oid": format!("{IF_NAME_COLUMN}.7"), "value": 12 },
            ]),
        );
        assert_eq!(interface_of(&odd, None).as_deref(), Some("12"));
        let not_a_list = json!({ "trapOid": LINK_DOWN, "varbinds": "not a list" });
        assert_eq!(
            Value::Object(snmp_trap_event_attributes(&not_a_list, None)),
            json!({
                "event.domain": "network",
                "event.name": "interface.down",
                "event.kind": "problem",
                "event.category": "interface"
            })
        );
    }

    #[test]
    fn the_index_to_look_a_name_up_for() {
        assert_eq!(
            snmp_trap_interface_index(&trap(LINK_DOWN, link_varbinds(10101))),
            Some(10101)
        );
        assert_eq!(
            snmp_trap_interface_index(&trap(LINK_UP, link_varbinds(1))),
            Some(1)
        );
        // A trap that names its interface leaves nothing to look up.
        let mut named = link_varbinds(7);
        if let Some(varbinds) = named.as_array_mut() {
            varbinds.push(json!({ "oid": format!("{IF_DESCR_COLUMN}.7"), "value": "ether7" }));
        }
        assert_eq!(snmp_trap_interface_index(&trap(LINK_DOWN, named)), None);
        for oid in [COLD_START, WARM_START, AUTHENTICATION_FAILURE, ""] {
            assert_eq!(
                snmp_trap_interface_index(&trap(oid, link_varbinds(7))),
                None
            );
        }
        for value in [
            "0",
            "-1",
            "1.5",
            "seven",
            "",
            "07",
            "1e3",
            "2147483648",
            "99999999999",
            " ",
            "１２",
        ] {
            let one = trap(
                LINK_DOWN,
                json!([{ "oid": format!("{IF_INDEX_COLUMN}.7"), "value": value }]),
            );
            assert_eq!(snmp_trap_interface_index(&one), None, "{value}");
        }
        let largest = trap(
            LINK_DOWN,
            json!([{ "oid": format!("{IF_INDEX_COLUMN}.1"), "value": "2147483647" }]),
        );
        assert_eq!(
            snmp_trap_interface_index(&largest),
            Some(MAX_INTERFACE_INDEX)
        );
    }

    #[test]
    fn the_label_an_alert_title_gives_the_interface() {
        let vendor_trap = trap(
            "1.3.6.1.4.1.9.9.276.0.1",
            json!([{ "oid": format!("{IF_NAME_COLUMN}.3"), "value": "Gi0/3" }]),
        );
        assert_eq!(snmp_trap_interface_label(&vendor_trap, Some("x")), "Gi0/3");
        assert_eq!(
            snmp_trap_interface_label(&trap(LINK_DOWN, link_varbinds(9)), Some(" Gi0/9 ")),
            "Gi0/9"
        );
        assert_eq!(
            snmp_trap_interface_label(&trap(LINK_DOWN, link_varbinds(9)), None),
            "ifIndex 9"
        );
        // The label takes only a real index; the event's own name keeps what the trap said.
        let bad_index = trap(
            LINK_DOWN,
            json!([{ "oid": format!("{IF_INDEX_COLUMN}.1"), "value": "07" }]),
        );
        assert_eq!(snmp_trap_interface_label(&bad_index, None), "");
        assert_eq!(
            interface_of(&bad_index, None).as_deref(),
            Some("ifIndex 07")
        );
    }
}
