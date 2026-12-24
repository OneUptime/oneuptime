//! Which rows of a table of Wi-Fi networks are networks people join (`WifiInternalNetwork`).
//!
//! Access points run networks of their own: UniFi's mesh links and the hidden network new devices
//! are taken in by, and an Extreme controller's links between access points. Nobody configured or
//! joins them, so a list of networks, its count and its alerts leave them out.

use super::text_of;
use serde_json::Value;

/// Columns of UBNT-UniFi-MIB's `unifiVapTable`: the name of the network, the interface and its use.
const UNIFI_NAME: &str = "1.3.6.1.4.1.41112.1.6.1.2.1.6";
const UNIFI_INTERFACE: &str = "1.3.6.1.4.1.41112.1.6.1.2.1.7";
const UNIFI_USAGE: &str = "1.3.6.1.4.1.41112.1.6.1.2.1.23";
/// `wlanServiceType` of HIPATH-WIRELESS-HWC-MIB: 3 is a link between access points, 6 a mesh.
const EXTREME_SERVICE_TYPE: &str = "1.3.6.1.4.1.4329.15.3.3.4.4.1.3";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NetworkRow {
    Joinable,
    /// A network the device runs for itself, or an interface of it that has none.
    OfTheDevice,
    /// The column of the name held nothing: the device may not have that column at all.
    Blank,
}

/// What a row is. `name` is none in a table without a column for the names; `read` gives what the
/// device sent for a column.
pub(super) fn network_row<'v>(
    name: Option<&str>,
    read: impl Fn(&str) -> Option<&'v Value>,
) -> NetworkRow {
    if is_run_by_the_device(read) {
        return NetworkRow::OfTheDevice;
    }
    match name.map(str::trim) {
        Some("") => NetworkRow::Blank,
        // What vendors write for an interface that broadcasts nothing.
        Some(name) if name.eq_ignore_ascii_case("n/a") || name.bytes().all(|b| b == b'-') => {
            NetworkRow::OfTheDevice
        }
        _ => NetworkRow::Joinable,
    }
}

fn is_run_by_the_device<'v>(read: impl Fn(&str) -> Option<&'v Value>) -> bool {
    let text = |oid: &str| {
        let sent = read(oid).map(text_of).unwrap_or_default();
        sent.trim().to_string()
    };
    let name = text(UNIFI_NAME);
    matches!(
        text(UNIFI_USAGE).to_lowercase().as_str(),
        "downlink" | "uplink"
    ) || text(UNIFI_INTERFACE).to_lowercase().starts_with("vwire")
        || is_generated(&name, "vwire-")
        || is_generated(&name, "element-")
        || matches!(text(EXTREME_SERVICE_TYPE).as_str(), "3" | "6")
}

/// Whether UniFi made this name: a word, and 16 lower case hexadecimal digits.
fn is_generated(name: &str, word: &str) -> bool {
    name.strip_prefix(word).is_some_and(|digits| {
        digits.len() == 16
            && digits
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}
