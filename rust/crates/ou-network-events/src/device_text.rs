//! The texts that a network device keeps: its name, the names of its ports, the rows of its
//! tables.
//!
//! An SNMP agent sends a text as octets, and does not say that they are text. Probes used to take
//! only plain ASCII for text and wrote anything else in hex, so that "Büro 2" was
//! `42:c3:bc:72:6f:20:32` (#17787). Such probes still run, and what they read is stored: names of
//! ports, and incidents that are open for one.

use std::borrow::Cow;

/// The octets as text, or none when they are not text. Closing nulls are padding. Any other
/// control character but a tab or a line break says that the octets are binary, and so do nulls
/// alone: they are a value of zeros, such as an unset MAC address.
pub fn octets_as_text(octets: &[u8]) -> Option<&str> {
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

/// Octets the way a hardware address is written: `00:1b:54:c2:7a:01`.
pub fn octets_in_hex(octets: &[u8]) -> String {
    let pairs: Vec<String> = octets.iter().map(|octet| format!("{octet:02x}")).collect();
    pairs.join(":")
}

fn is_plain_ascii(octets: &[u8]) -> bool {
    octets
        .iter()
        .all(|octet| matches!(octet, b'\t' | b'\n' | b'\r' | b' '..=b'~'))
}

/// The octets as text when all of them are plain ASCII, and in hex otherwise: how probes wrote
/// every text, and how they write what can be an address as well as a name.
pub fn plain_ascii_or_hex(octets: &[u8]) -> String {
    match std::str::from_utf8(octets) {
        Ok(text) if is_plain_ascii(octets) => text.to_string(),
        _ => octets_in_hex(octets),
    }
}

/// The octets of a text such as `42:c3:bc`.
fn octets_of_hex(hex: &str) -> Option<Vec<u8>> {
    let octet = |pair: &str| {
        let is_pair = pair.len() == 2 && pair.bytes().all(|digit| digit.is_ascii_hexdigit());
        u8::from_str_radix(pair, 16).ok().filter(|_| is_pair)
    };
    hex.split(':').map(octet).collect()
}

/// A name of a device or of a part of it, to be read or compared: the text it stands for when a
/// probe wrote it in hex, and the name itself otherwise.
pub fn readable_name(name: &str) -> Cow<'_, str> {
    let octets = octets_of_hex(name.trim()).filter(|octets| !is_plain_ascii(octets));
    match octets.as_deref().and_then(octets_as_text) {
        Some(text) => Cow::Owned(text.to_string()),
        None => Cow::Borrowed(name),
    }
}

/// Whether two names are one, whether or not a probe wrote either of them in hex.
pub fn is_same_name(one: &str, other: &str) -> bool {
    one == other || readable_name(one) == readable_name(other)
}

/// The name as probes used to write it, whichever form it has here. Only the nulls that a device
/// put at its end are not told.
pub fn name_in_former_writing(name: &str) -> String {
    plain_ascii_or_hex(readable_name(name).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXTS: [(&[u8], &str); 8] = [
        (b"Gi0/1", "Gi0/1"),
        (b"", ""),
        (b"On battery\0", "On battery"),
        (b"Fan 1\0\0\0\0", "Fan 1"),
        ("Büro 2. OG".as_bytes(), "Büro 2. OG"),
        ("Zürich\0".as_bytes(), "Zürich"),
        ("電源障害".as_bytes(), "電源障害"),
        ("\u{feff}42 °C".as_bytes(), "42 °C"),
    ];

    const NO_TEXTS: [&[u8]; 6] = [
        b"\x00\x1b\x54\xc2\x7a\x01",
        b"\0\0\0\0",
        b"ab\0cd",
        b"\x1b[31mred",
        b"Ger\xe4t",
        b"up\x7f",
    ];

    #[test]
    fn text_is_told_from_binary() {
        for (octets, text) in TEXTS {
            assert_eq!(octets_as_text(octets), Some(text));
        }
        for octets in NO_TEXTS {
            assert_eq!(octets_as_text(octets), None, "{octets:?}");
        }
    }

    /// The hex on the left is what the Node probe wrote (`isPrintableBuffer`).
    #[test]
    fn a_name_in_hex_is_read_as_the_text_it_stands_for() {
        for (written, text) in [
            ("42:c3:bc:72:6f:20:32:2e:20:4f:47", "Büro 2. OG"),
            ("42:C3:BC:72:6F", "Büro"),
            ("4f:6e:20:62:61:74:74:65:72:79:00", "On battery"),
            ("e9:9b:bb:e6:ba:90:e9:9a:9c:e5:ae:b3", "電源障害"),
        ] {
            assert_eq!(readable_name(written), text);
        }
        for (octets, text) in TEXTS {
            assert_eq!(readable_name(&plain_ascii_or_hex(octets)), text);
            assert!(is_same_name(&plain_ascii_or_hex(octets), text));
        }
        assert!(!is_same_name("42:c3:bc:72:6f", "Buro"));
        // An address, a name that only looks like hex, and hex that a probe never wrote: it wrote
        // "On" as text.
        for name in [
            "00:1b:54:c2:7a:01",
            "Gi0/1",
            "",
            "fc",
            "fc:1",
            "+1:+2",
            "4f:6e",
            "42:c3:bc:",
            "Büro",
        ] {
            assert_eq!(readable_name(name), name);
        }
        for octets in NO_TEXTS {
            let hex = octets_in_hex(octets);
            assert_eq!(readable_name(&hex), hex);
        }
    }

    #[test]
    fn a_name_has_one_former_writing_whichever_probe_read_it() {
        for (octets, text) in TEXTS {
            let former = plain_ascii_or_hex(text.as_bytes());
            assert_eq!(name_in_former_writing(text), former);
            assert_eq!(name_in_former_writing(&plain_ascii_or_hex(octets)), former);
        }
        assert_eq!(name_in_former_writing("Büro"), "42:c3:bc:72:6f");
        assert_eq!(name_in_former_writing("Gi0/1"), "Gi0/1");
    }
}
