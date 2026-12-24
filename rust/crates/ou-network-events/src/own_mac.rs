//! Which MAC address is a device's own, out of the addresses of its interfaces
//! (`DeviceOwnMacUtil` of the Node server).
//!
//! A device has an address on every port, and an inventory has one line for it. The choice goes
//! by what does not change between two polls, never by a port's status, so it stays the same.

/// An interface that has a MAC address.
#[derive(Debug, Clone, Copy)]
pub struct Port<'a> {
    /// Its number (`ifIndex`).
    pub index: u32,
    /// Its address, written as `aa:bb:cc:dd:ee:ff`.
    pub mac: &'a str,
    /// Its kind (`ifType`), when the device says it.
    pub interface_type: Option<u32>,
}

/// The kinds that are Ethernet. Today's agents say 6 for all of them.
const ETHERNET: [u32; 4] = [6, 62, 69, 117];
/// Of an address's first octet: it is a group's, not a single device's.
const GROUP: u8 = 0x01;
/// Of an address's first octet: it was assigned, not burned in by the maker.
const ASSIGNED: u8 = 0x02;

/// The address burned into the lowest-numbered Ethernet port. A device that has none is known by
/// the one of another interface, such as its radio, and a virtual machine by the address assigned
/// to its Ethernet port.
pub fn own_mac<'a>(ports: &[Port<'a>]) -> Option<&'a str> {
    let mut ports: Vec<(Port<'a>, bool)> = ports
        .iter()
        .filter_map(|port| Some((*port, first_octet(port.mac)? & ASSIGNED == 0)))
        .collect();
    ports.sort_by_key(|(port, _)| port.index);
    let is_ethernet = |port: &Port<'_>| {
        port.interface_type
            .is_some_and(|kind| ETHERNET.contains(&kind))
    };
    ports
        .iter()
        .find(|(port, is_burned_in)| *is_burned_in && is_ethernet(port))
        .or_else(|| ports.iter().find(|(_, is_burned_in)| *is_burned_in))
        .or_else(|| ports.iter().find(|(port, _)| is_ethernet(port)))
        .map(|(port, _)| port.mac)
}

/// The first octet of an address that one device can own: six octets, not all of them zero, and
/// no group's address, as the one of all ones is.
fn first_octet(mac: &str) -> Option<u8> {
    let octets: Vec<u8> = mac
        .split(':')
        .map(|octet| u8::from_str_radix(octet, 16).ok())
        .collect::<Option<_>>()?;
    let first = *octets.first()?;
    (octets.len() == 6 && first & GROUP == 0 && octets.iter().any(|octet| *octet != 0))
        .then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOPBACK: u32 = 24;
    const PROP_VIRTUAL: u32 = 53;
    const WIFI: u32 = 71;
    const TUNNEL: u32 = 131;

    fn chosen(ports: &[(u32, &'static str, u32)]) -> Option<&'static str> {
        let ports: Vec<Port<'static>> = ports
            .iter()
            .map(|&(index, mac, kind)| Port {
                index,
                mac,
                interface_type: Some(kind),
            })
            .collect();
        own_mac(&ports)
    }

    #[test]
    fn a_device_is_known_by_the_address_burned_into_its_first_ethernet_port() {
        // A Meraki MR16: its second radio has a made-up address.
        let access_point = [
            (1, "00:18:0a:34:36:c4", 6),
            (2, "00:18:0a:34:36:c5", WIFI),
            (3, "02:18:1a:34:36:c4", WIFI),
        ];
        assert_eq!(chosen(&access_point), Some("00:18:0a:34:36:c4"));
        let in_any_order = [
            (30, "00:aa:00:00:00:30", 6),
            (4, "00:aa:00:00:00:04", 6),
            (1, "00:aa:00:00:00:01", PROP_VIRTUAL),
        ];
        assert_eq!(chosen(&in_any_order), Some("00:aa:00:00:00:04"));
        // A Linux host: docker0 and a bridge are not the host.
        let host = [
            (2, "02:42:ac:11:00:02", 6),
            (3, "52:54:00:12:34:56", 6),
            (4, "3c:ec:ef:12:34:56", 6),
        ];
        assert_eq!(chosen(&host), Some("3c:ec:ef:12:34:56"));
        for kind in ETHERNET {
            let ports = [
                (1, "00:aa:00:00:00:01", 209),
                (2, "00:aa:00:00:00:02", kind),
            ];
            assert_eq!(chosen(&ports), Some("00:aa:00:00:00:02"), "{kind}");
        }
    }

    #[test]
    fn a_device_without_such_a_port_is_known_by_the_next_best() {
        assert_eq!(
            chosen(&[(1, "6c:c3:b2:4f:cd:e7", WIFI)]),
            Some("6c:c3:b2:4f:cd:e7")
        );
        // A virtual machine.
        assert_eq!(
            chosen(&[(2, "52:54:00:ab:cd:ef", 6)]),
            Some("52:54:00:ab:cd:ef")
        );
        let made_up = [
            (3, "02:18:1a:34:36:c4", WIFI),
            (4, "02:00:5e:00:00:01", TUNNEL),
        ];
        assert_eq!(chosen(&made_up), None);
        // An agent that does not say what its interfaces are.
        let port = Port {
            index: 1,
            mac: "00:aa:00:00:00:01",
            interface_type: None,
        };
        assert_eq!(own_mac(&[port]), Some("00:aa:00:00:00:01"));
    }

    #[test]
    fn what_no_single_device_owns_is_no_address_of_it() {
        let none = [
            (1, "00:00:00:00:00:00", 6),
            (2, "ff:ff:ff:ff:ff:ff", 6),
            (3, "01:00:5e:00:00:01", 6),
            (4, "33:33:00:00:00:01", 6),
            (5, "0a:00:00:01", TUNNEL),
            (6, "00:11:22:33:44:55:66:77", 6),
            (7, "not a mac", 6),
            (8, "", LOOPBACK),
        ];
        assert_eq!(chosen(&none), None);
        assert_eq!(chosen(&[]), None);
    }
}
