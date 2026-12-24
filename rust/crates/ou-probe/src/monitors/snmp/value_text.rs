//! How a value an SNMP device sent is written for people, in the rows of a walk and in the
//! varbinds of a trap (`SnmpWalkRowFormatter.ts`). What a poll stores of an OID is written by
//! [`SnmpValue::to_json_scalar`], which takes only plain ASCII as text.

use super::{SnmpValue, SnmpVarbind, SnmpWalkRow, SNMP_WALK_MAX_VALUE_LENGTH};
use ou_config::js;
use serde_json::Value;

/// The octets a value may have in hex: two digits each, and a blank between them.
const MAX_HEX_OCTETS: usize = (SNMP_WALK_MAX_VALUE_LENGTH + 1) / 3;

/// The octets as text, or none when they are not text. Closing nulls are padding. Any other
/// control character but a tab or a line break says that the octets are binary, and so do nulls
/// alone: they are a value of zeros, such as an unset MAC address.
fn octets_as_text(octets: &[u8]) -> Option<&str> {
    let end = octets.iter().rposition(|&octet| octet != 0);
    if end.is_none() && !octets.is_empty() {
        return None;
    }
    let content = &octets[..end.map_or(0, |last| last + 1)];
    let is_binary = content
        .iter()
        .any(|octet| octet.is_ascii_control() && !matches!(octet, b'\t' | b'\n' | b'\r'));
    if is_binary {
        return None;
    }
    let text = std::str::from_utf8(content).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(text))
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

    /// The monitors of a device compare what a poll stored of an OID. It has always been in this
    /// form, so it stays in it.
    #[test]
    fn a_poll_takes_only_plain_ascii_as_text() {
        for (content, stored) in [
            (b"UPS on battery".as_slice(), "UPS on battery"),
            (b"On\0", "4f:6e:00"),
            ("42 °C".as_bytes(), "34:32:20:c2:b0:43"),
            (b"\x00\x11\x22\xaa\xbb\xcc", "00:11:22:aa:bb:cc"),
        ] {
            assert_eq!(octets(content).to_json_scalar(), json!(stored));
        }
    }
}
