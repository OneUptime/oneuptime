//! Which side of a conversation is the service, by its port (`NetworkFlowApplication.ts`).
//!
//! A client picks a new port for every connection. With that port made 0, all its connections to
//! a service are one conversation, not a thousand.

use Transport::{Both, Tcp, Udp};

pub(super) const TCP: u8 = 6;
const UDP: u8 = 17;
const DCCP: u8 = 33;
const SCTP: u8 = 132;

/// The lowest port an operating system hands out to a client: Linux takes 32768 to 60999,
/// Windows and the BSDs 49152 to 65535 (`EPHEMERAL_PORT_FLOOR`).
const FIRST_CLIENT_PORT: u16 = 32_768;

/// The lowest port that anyone may register; those below it are the well-known ones.
const FIRST_REGISTERED_PORT: u16 = 1024;

/// What a service is spoken to over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transport {
    Tcp,
    Udp,
    Both,
}

/// The known services on a port that is not a service's by its number alone, as those below
/// [`FIRST_REGISTERED_PORT`] are (`KNOWN_SERVICES`). The dashboard names traffic by the same list,
/// to which a test below holds this one.
const KNOWN_SERVICES: [(u16, Transport); 32] = [
    (1194, Both),  // OpenVPN
    (1433, Tcp),   // SQL Server
    (1521, Tcp),   // Oracle Database
    (1701, Udp),   // L2TP
    (1723, Tcp),   // PPTP
    (1812, Udp),   // RADIUS
    (1813, Udp),   // RADIUS Accounting
    (1883, Tcp),   // MQTT
    (2049, Both),  // NFS
    (2055, Udp),   // NetFlow
    (3306, Tcp),   // MySQL
    (3389, Both),  // Remote Desktop
    (3478, Both),  // STUN
    (4500, Udp),   // IPsec NAT-T
    (4739, Udp),   // IPFIX
    (5060, Both),  // SIP
    (5061, Tcp),   // SIP over TLS
    (5222, Tcp),   // XMPP
    (5353, Udp),   // mDNS
    (5432, Tcp),   // PostgreSQL
    (5672, Tcp),   // AMQP
    (5900, Tcp),   // VNC
    (6343, Udp),   // sFlow
    (6379, Tcp),   // Redis
    (6443, Tcp),   // Kubernetes API
    (8080, Tcp),   // HTTP (8080)
    (8443, Tcp),   // HTTPS (8443)
    (9092, Tcp),   // Kafka
    (9200, Tcp),   // Elasticsearch
    (11211, Both), // Memcached
    (27017, Tcp),  // MongoDB
    (51820, Udp),  // WireGuard
];

/// Whether packets of an IP protocol carry ports (`PORT_PROTOCOL_NUMBERS`).
pub(super) fn has_ports(protocol: u8) -> bool {
    matches!(protocol, TCP | UDP | DCCP | SCTP)
}

/// How much a port looks like a service's (`ServiceLikeness`), the least first.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ServiceLikeness {
    /// One a client is given.
    None,
    /// Neither a client's nor known.
    Registered,
    /// That of a known service, or a well-known one.
    Service,
}

fn service_likeness(protocol: u8, port: u16) -> ServiceLikeness {
    let is_known = KNOWN_SERVICES.iter().any(|&(known, transport)| {
        known == port
            && match transport {
                Both => true,
                Tcp => protocol != UDP,
                Udp => protocol != TCP,
            }
    });
    if port < FIRST_REGISTERED_PORT || is_known {
        ServiceLikeness::Service
    } else if port >= FIRST_CLIENT_PORT {
        ServiceLikeness::None
    } else {
        ServiceLikeness::Registered
    }
}

/// The source and destination port, with a client's made 0 where the other side is plainly the
/// service (`foldEphemeralPort`). Two ports that look alike stay as they are, and so does what a
/// protocol without ports writes there, such as the type and code of ICMP.
pub(super) fn fold_client_port(protocol: u8, source: u16, destination: u16) -> (u16, u16) {
    if !has_ports(protocol) || source == destination || source == 0 || destination == 0 {
        return (source, destination);
    }
    let from = service_likeness(protocol, source);
    let to = service_likeness(protocol, destination);
    match from.cmp(&to) {
        std::cmp::Ordering::Less => (0, destination),
        std::cmp::Ordering::Greater => (source, 0),
        std::cmp::Ordering::Equal => (source, destination),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_s_port_is_folded_away_and_a_service_s_stays() {
        for (protocol, ports, folded) in [
            // A Linux client's connections, and the answers to them.
            (TCP, (40_000, 443), (0, 443)),
            (TCP, (40_001, 443), (0, 443)),
            (TCP, (443, 40_000), (443, 0)),
            // A Windows client's.
            (TCP, (51_000, 443), (0, 443)),
            // DNS and PostgreSQL.
            (UDP, (33_000, 53), (0, 53)),
            (TCP, (33_000, 5432), (0, 5432)),
            // WireGuard listens among the ports of clients.
            (UDP, (51_000, 51_820), (0, 51_820)),
            (TCP, (51_000, 51_820), (51_000, 51_820)),
            // A service of one's own, which has no name here.
            (TCP, (40_000, 9000), (0, 9000)),
            (TCP, (5000, 80), (0, 80)),
            // Two services, two clients, and twice the same port say nothing.
            (TCP, (80, 443), (80, 443)),
            (UDP, (5353, 53), (5353, 53)),
            (UDP, (5000, 5001), (5000, 5001)),
            (TCP, (40_000, 50_000), (40_000, 50_000)),
            (UDP, (123, 123), (123, 123)),
            (TCP, (0, 443), (0, 443)),
            // SCTP and DCCP have ports too, and services known for either of the others.
            (SCTP, (40_000, 5432), (0, 5432)),
            (DCCP, (40_000, 500), (0, 500)),
            // The type and code of an ICMP echo request, where others have their port.
            (1, (0, 2048), (0, 2048)),
            (47, (50_000, 80), (50_000, 80)),
        ] {
            let (source, destination) = ports;
            assert_eq!(
                fold_client_port(protocol, source, destination),
                folded,
                "protocol {protocol}, {source} to {destination}"
            );
        }
    }

    #[test]
    fn the_known_services_are_those_the_dashboard_names() -> Result<(), std::num::ParseIntError> {
        let dashboard = include_str!(
            "../../../../../../packages/Common/Types/NetFlow/NetworkFlowApplication.ts"
        );
        let mut services = Vec::new();
        for line in dashboard.lines() {
            // { port: 20, name: "FTP Data", transport: "tcp" },
            let Some(row) = line.trim().strip_prefix("{ port: ") else {
                continue;
            };
            let (port, row) = row.split_once(',').unwrap_or_default();
            let port: u16 = port.parse()?;
            if port < FIRST_REGISTERED_PORT {
                continue;
            }
            let transport = match row.rsplit('"').nth(1) {
                Some("tcp") => Tcp,
                Some("udp") => Udp,
                Some("both") => Both,
                other => {
                    assert_eq!(other, Some("tcp"), "{line}");
                    continue;
                }
            };
            services.push((port, transport));
        }
        assert_eq!(services, KNOWN_SERVICES);
        Ok(())
    }
}
