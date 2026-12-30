//! Who talked to whom, read from the first bytes of a sampled packet (`PacketHeaderDecoder.ts`):
//! through Ethernet, VLAN tags and MPLS labels to IPv4 or IPv6, and to the ports behind it.

use super::ports::{has_ports, TCP};
use bytes::Buf;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Which header a sample begins with (`header_protocol` of sFlow's `sampled_header`).
const ETHERNET: u32 = 1;
const IPV4: u32 = 11;
const IPV6: u32 = 12;

const MAX_VLAN_TAGS: usize = 2;
const MAX_MPLS_LABELS: usize = 8;
const MAX_IPV6_EXTENSION_HEADERS: usize = 8;

/// The mark of the last label of an MPLS stack.
const LAST_MPLS_LABEL: u32 = 0x100;

/// IPv6's extension headers, which stand before the header of the transport.
const HOP_BY_HOP: u8 = 0;
const ROUTING: u8 = 43;
const FRAGMENT: u8 = 44;
const AUTHENTICATION: u8 = 51;
const DESTINATION_OPTIONS: u8 = 60;

/// What a packet's headers say of it (`DecodedPacketHeader`). A port is 0 when the packet has
/// none, or when the sample ends before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PacketHeader {
    pub(super) source: IpAddr,
    pub(super) destination: IpAddr,
    pub(super) protocol: u8,
    pub(super) source_port: u16,
    pub(super) destination_port: u16,
    pub(super) tcp_flags: u8,
    pub(super) tos: u8,
}

impl PacketHeader {
    fn new(source: impl Into<IpAddr>, destination: impl Into<IpAddr>, tos: u8) -> Self {
        Self {
            source: source.into(),
            destination: destination.into(),
            protocol: 0,
            source_port: 0,
            destination_port: 0,
            tcp_flags: 0,
            tos,
        }
    }

    /// With the protocol, and what its header at the start of `transport` says.
    fn with_transport(mut self, protocol: u8, mut transport: &[u8]) -> Self {
        self.protocol = protocol;
        if !has_ports(protocol) {
            return self;
        }
        if protocol == TCP {
            self.tcp_flags = transport.get(13).copied().unwrap_or(0);
        }
        if let (Ok(source), Ok(destination)) = (transport.try_get_u16(), transport.try_get_u16()) {
            self.source_port = source;
            self.destination_port = destination;
        }
        self
    }
}

/// Reads a packet from its first bytes, which begin with the header that `header_protocol`
/// names. None when there is no IP packet in it, as in ARP.
pub(super) fn read_packet_header(header_protocol: u32, bytes: &[u8]) -> Option<PacketHeader> {
    match header_protocol {
        ETHERNET => read_ethernet(bytes),
        IPV4 => read_ipv4(bytes),
        IPV6 => read_ipv6(bytes),
        _ => None,
    }
}

fn read_ethernet(frame: &[u8]) -> Option<PacketHeader> {
    // Behind the two hardware addresses: the kind of what follows.
    let mut rest = frame.get(12..)?;
    let mut kind = rest.try_get_u16().ok()?;
    for _ in 0..MAX_VLAN_TAGS {
        if !matches!(kind, 0x8100 | 0x88a8 | 0x9100) {
            break;
        }
        rest.try_get_u16().ok()?;
        kind = rest.try_get_u16().ok()?;
    }
    match kind {
        0x0800 => read_ipv4(rest),
        0x86dd => read_ipv6(rest),
        0x8847 | 0x8848 => {
            for _ in 0..MAX_MPLS_LABELS {
                if rest.try_get_u32().ok()? & LAST_MPLS_LABEL != 0 {
                    // Nothing names the packet under the labels but its own version.
                    return read_ipv4(rest).or_else(|| read_ipv6(rest));
                }
            }
            None
        }
        _ => None,
    }
}

fn read_ipv4(packet: &[u8]) -> Option<PacketHeader> {
    let header = packet.first_chunk::<20>()?;
    let length = usize::from(header[0] & 0x0f) * 4;
    if header[0] >> 4 != 4 || length < header.len() {
        return None;
    }
    let read = PacketHeader::new(
        Ipv4Addr::new(header[12], header[13], header[14], header[15]),
        Ipv4Addr::new(header[16], header[17], header[18], header[19]),
        header[1],
    );
    let is_first_fragment = u16::from_be_bytes([header[6], header[7]]) & 0x1fff == 0;
    let transport = packet.get(length..).filter(|_| is_first_fragment);
    Some(read.with_transport(header[9], transport.unwrap_or_default()))
}

fn read_ipv6(packet: &[u8]) -> Option<PacketHeader> {
    let (header, mut rest) = packet.split_first_chunk::<40>()?;
    if header[0] >> 4 != 6 {
        return None;
    }
    let mut addresses = &header[8..];
    let source = Ipv6Addr::from(addresses.try_get_u128().ok()?);
    let destination = Ipv6Addr::from(addresses.try_get_u128().ok()?);
    let read = PacketHeader::new(source, destination, (header[0] << 4) | (header[1] >> 4));
    let mut next = header[6];
    for _ in 0..MAX_IPV6_EXTENSION_HEADERS {
        if !matches!(
            next,
            HOP_BY_HOP | ROUTING | FRAGMENT | AUTHENTICATION | DESTINATION_OPTIONS
        ) {
            break;
        }
        let Some(&[following, length, fragment_high, fragment_low, ..]) = rest.first_chunk::<8>()
        else {
            // What follows was not sampled.
            rest = &[];
            break;
        };
        let length = usize::from(length);
        rest = match next {
            // Only the first fragment has the header of the transport.
            FRAGMENT if u16::from_be_bytes([fragment_high, fragment_low]) >> 3 != 0 => &[],
            FRAGMENT => rest.get(8..).unwrap_or_default(),
            AUTHENTICATION => rest.get((length + 2) * 4..).unwrap_or_default(),
            _ => rest.get((length + 1) * 8..).unwrap_or_default(),
        };
        next = following;
    }
    Some(read.with_transport(next, rest))
}
