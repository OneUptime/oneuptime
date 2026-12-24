//! How a value an SNMP device sent is written for people: in the rows of a walk and in the
//! varbinds of a trap (`SnmpWalkRowFormatter.ts`), and in what a poll says of a device. Text is
//! told from binary by one rule, [`octets_as_text`]. Binary is `00 1B 54` in a walk or a trap and
//! `00:1b:54` in a poll, as it always was: monitors compare it.

use super::{oid_is_under, SnmpValue, SnmpVarbind, SnmpWalkRow, SNMP_WALK_MAX_VALUE_LENGTH};
use ou_config::js;
use ou_network_events::device_text::{octets_as_text, octets_in_hex, plain_ascii_or_hex};
use serde_json::Value;

/// The octets a value may have in hex: two digits each, and a blank between them.
const MAX_HEX_OCTETS: usize = (SNMP_WALK_MAX_VALUE_LENGTH + 1) / 3;

/// The objects of the standard MIBs that are hardware addresses, also where the octets of one
/// happen to spell something: `ifPhysAddress`, `atPhysAddress`, `ipNetToMediaPhysAddress`,
/// `ipNetToPhysicalPhysAddress`, `dot1dBaseBridgeAddress` and `dot1dTpFdbAddress`.
const HARDWARE_ADDRESSES: [&str; 6] = [
    "1.3.6.1.2.1.2.2.1.6",
    "1.3.6.1.2.1.3.1.1.2",
    "1.3.6.1.2.1.4.22.1.2",
    "1.3.6.1.2.1.4.35.1.4",
    "1.3.6.1.2.1.17.1.1",
    "1.3.6.1.2.1.17.4.3.1.1",
];
/// Those that are an address or a name, and do not say which: the IDs that LLDP gives a chassis
/// and a port, the device's own (`lldpLocChassisId`, `lldpLocPortId`) and those of its neighbours
/// (`lldpRemChassisId`, `lldpRemPortId`).
const IDS_OF_LLDP: [&str; 4] = [
    "1.0.8802.1.1.2.1.3.2",
    "1.0.8802.1.1.2.1.3.7.1.3",
    "1.0.8802.1.1.2.1.4.1.1.5",
    "1.0.8802.1.1.2.1.4.1.1.7",
];

/// What a poll writes for an octet string: its text, or its octets in hex when it is none.
pub(super) fn text_or_hex(octets: &[u8]) -> String {
    octets_as_text(octets).map_or_else(|| octets_in_hex(octets), str::to_string)
}

impl SnmpVarbind {
    /// What a poll says of an OID, or of a cell of a table. An address stays one, whatever its
    /// octets spell.
    pub(super) fn polled_value(&self) -> Value {
        let is_one_of =
            |objects: &[&str]| objects.iter().any(|object| oid_is_under(&self.oid, object));
        match &self.value {
            SnmpValue::OctetString(octets) if is_one_of(&HARDWARE_ADDRESSES) => {
                Value::String(octets_in_hex(octets))
            }
            SnmpValue::OctetString(octets) if is_one_of(&IDS_OF_LLDP) => {
                Value::String(plain_ascii_or_hex(octets))
            }
            value => value.to_json_scalar(),
        }
    }
}

/// A value as it is shown, and whether it is octets in hex and was cut.
struct ShownValue {
    value: Value,
    is_hex: bool,
    is_cut: bool,
}

impl ShownValue {
    fn text(text: &str) -> Self {
        let kept = js::utf16_prefix(text, SNMP_WALK_MAX_VALUE_LENGTH);
        Self {
            value: Value::String(kept.to_string()),
            is_hex: false,
            is_cut: kept.len() < text.len(),
        }
    }

    fn hex(octets: &[u8]) -> Self {
        let pairs: Vec<String> = octets
            .iter()
            .take(MAX_HEX_OCTETS)
            .map(|octet| format!("{octet:02X}"))
            .collect();
        Self {
            value: Value::String(pairs.join(" ")),
            is_hex: true,
            is_cut: octets.len() > MAX_HEX_OCTETS,
        }
    }

    fn of(value: &SnmpValue) -> Self {
        match value {
            SnmpValue::OctetString(octets) => {
                octets_as_text(octets).map_or_else(|| Self::hex(octets), Self::text)
            }
            SnmpValue::Opaque(octets) | SnmpValue::Unknown(_, octets) => Self::hex(octets),
            // A whole number past 2^53 loses its last digits as a number of JavaScript.
            SnmpValue::Counter64(number) => Self::text(&number.to_string()),
            SnmpValue::Boolean(is_true) => Self::text(&is_true.to_string()),
            other => match other.to_json_scalar() {
                Value::String(text) => Self::text(&text),
                scalar => Self {
                    value: scalar,
                    is_hex: false,
                    is_cut: false,
                },
            },
        }
    }
}

/// One varbind as a row of a walk.
pub(super) fn format_walk_row(varbind: &SnmpVarbind) -> SnmpWalkRow {
    let shown = ShownValue::of(&varbind.value);
    SnmpWalkRow {
        oid: varbind.oid.clone(),
        data_type: varbind.value.data_type(),
        value: shown.value,
        is_hex: shown.is_hex.then_some(true),
        is_cut: shown.is_cut.then_some(true),
    }
}

/// The value a trap carries, always as text (`SnmpTrapReceiver.renderVarbindValue`).
pub fn trap_value_text(value: &SnmpValue) -> String {
    match ShownValue::of(value).value {
        Value::String(text) => text,
        Value::Null => String::new(),
        number => number.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn octets(content: &[u8]) -> SnmpValue {
        SnmpValue::OctetString(content.to_vec())
    }

    fn row(value: SnmpValue) -> Value {
        let row = format_walk_row(&SnmpVarbind {
            oid: "1.3.6.1.2.1.1.1.0".to_string(),
            value,
        });
        json!([row.value, row.is_hex, row.is_cut])
    }

    /// Issue #17354: a text was hex as soon as one of its octets was not plain ASCII.
    #[test]
    fn a_text_is_shown_as_the_device_wrote_it() {
        for (content, text) in [
            (b"On battery power\0".as_slice(), "On battery power"),
            (b"Fan 1 failed\0\0\0\0\0\0\0\0", "Fan 1 failed"),
            ("Stromausfall am Gerät".as_bytes(), "Stromausfall am Gerät"),
            ("42 °C".as_bytes(), "42 °C"),
            ("Port “3” – down\0".as_bytes(), "Port “3” – down"),
            ("電源障害".as_bytes(), "電源障害"),
            (b"Cisco IOS\r\nVersion\t15.2", "Cisco IOS\r\nVersion\t15.2"),
            ("\u{feff}Stra\u{df}e".as_bytes(), "Stra\u{df}e"),
            (b"ABCDEF", "ABCDEF"),
            (b"  x  ", "  x  "),
            (b"", ""),
        ] {
            assert_eq!(row(octets(content)), json!([text, null, null]));
            assert_eq!(trap_value_text(&octets(content)), text);
        }
    }

    #[test]
    fn what_is_no_text_is_hex() {
        for (content, hex) in [
            (b"\x00\x11\x22\xaa\xbb\xcc".as_slice(), "00 11 22 AA BB CC"),
            (b"\0\0\0\0\0\0", "00 00 00 00 00 00"),
            (b"ab\0cd", "61 62 00 63 64"),
            (b"\x1b[31mred", "1B 5B 33 31 6D 72 65 64"),
            (b"Ger\xe4t", "47 65 72 E4 74"),
            (b"up\x7f", "75 70 7F"),
        ] {
            assert_eq!(row(octets(content)), json!([hex, true, null]));
            assert_eq!(trap_value_text(&octets(content)), hex);
        }
        let opaque = SnmpValue::Opaque(b"\x9f\x78\x04".to_vec());
        assert_eq!(row(opaque), json!(["9F 78 04", true, null]));
    }

    #[test]
    fn a_number_stays_one_in_a_walk_and_is_text_in_a_trap() {
        for (value, in_walk, in_trap) in [
            (SnmpValue::Integer(-5), json!(-5), "-5"),
            (SnmpValue::Gauge32(42), json!(42), "42"),
            (
                SnmpValue::Counter64(u64::MAX),
                json!("18446744073709551615"),
                "18446744073709551615",
            ),
            (SnmpValue::Boolean(true), json!("true"), "true"),
            (SnmpValue::Null, json!(null), ""),
            (SnmpValue::NoSuchInstance, json!(null), ""),
        ] {
            assert_eq!(trap_value_text(&value), in_trap);
            assert_eq!(row(value), json!([in_walk, null, null]));
        }
    }

    #[test]
    fn a_value_too_long_to_show_is_cut_between_its_letters() {
        let long = "ü".repeat(SNMP_WALK_MAX_VALUE_LENGTH);
        assert_eq!(row(octets(long.as_bytes())), json!([long, null, null]));
        let longer = format!("{long}y");
        assert_eq!(row(octets(longer.as_bytes())), json!([long, null, true]));

        let hex = vec!["FF"; MAX_HEX_OCTETS].join(" ");
        let mut content = vec![0xff; MAX_HEX_OCTETS];
        assert_eq!(row(octets(&content)), json!([hex, true, null]));
        content.push(0xff);
        assert_eq!(row(octets(&content)), json!([hex, true, true]));
    }

    /// Issue #17787: a poll wrote a text in hex as soon as one of its octets was not plain ASCII,
    /// and no rule on the text was ever met. What is binary stays as the monitors know it.
    #[test]
    fn a_poll_writes_a_text_as_text_and_binary_in_hex_with_colons() {
        for (content, written) in [
            (b"UPS on battery".as_slice(), "UPS on battery"),
            (b"On battery\0", "On battery"),
            ("Büro 2. OG".as_bytes(), "Büro 2. OG"),
            ("42 °C".as_bytes(), "42 °C"),
            ("電源障害".as_bytes(), "電源障害"),
            (b"", ""),
            (b"\0\0\0\0", "00:00:00:00"),
            (b"\x00\x1b\x54\xc2\x7a\x01", "00:1b:54:c2:7a:01"),
            (b"Ger\xe4t", "47:65:72:e4:74"),
        ] {
            let polled = SnmpVarbind {
                oid: "1.3.6.1.4.1.318.1.1.1.4.1.1.0".to_string(),
                value: octets(content),
            };
            assert_eq!(polled.polled_value(), json!(written));
            assert_eq!(polled.value.to_display_string(), written);
        }
    }

    /// The octets of an address can spell a word: "Gerät" is six of them, and so is `ABCDEF`.
    #[test]
    fn an_address_that_is_polled_stays_one_whatever_its_octets_spell() {
        let polled = |oid: &str, content: &[u8]| {
            let value = octets(content);
            let oid = oid.to_string();
            SnmpVarbind { oid, value }.polled_value()
        };
        for address in [
            "1.3.6.1.2.1.2.2.1.6.3",
            "1.3.6.1.2.1.3.1.1.2.3.1.10.0.0.1",
            "1.3.6.1.2.1.4.22.1.2.3.10.0.0.1",
            "1.3.6.1.2.1.4.35.1.4.3.1.4.10.0.0.1",
            "1.3.6.1.2.1.17.1.1.0",
            "1.3.6.1.2.1.17.4.3.1.1.65.66.67.68.69.70",
        ] {
            assert_eq!(polled(address, b"ABCDEF"), json!("41:42:43:44:45:46"));
            let accented = polled(address, "Gerät".as_bytes());
            assert_eq!(accented, json!("47:65:72:c3:a4:74"));
            assert_eq!(polled(address, b""), json!(""));
        }
        for id in [
            "1.0.8802.1.1.2.1.3.2.0",
            "1.0.8802.1.1.2.1.3.7.1.3.12",
            "1.0.8802.1.1.2.1.4.1.1.5.0.12.1",
            "1.0.8802.1.1.2.1.4.1.1.7.0.12.1",
        ] {
            assert_eq!(polled(id, b"Gi0/12"), json!("Gi0/12"));
            let accented = polled(id, "Gerät".as_bytes());
            assert_eq!(accented, json!("47:65:72:c3:a4:74"));
        }
        // The name of a port is none, though its object is a neighbour of the address.
        let name = polled("1.3.6.1.2.1.2.2.1.2.3", "Gerät".as_bytes());
        assert_eq!(name, json!("Gerät"));
    }
}
