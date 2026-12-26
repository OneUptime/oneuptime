//! Opens the ports of the receivers.
//!
//! On Linux a port below 1024 is for root, and the probe runs as another user: its image starts
//! it with the right to open them (`oneuptime-network-rights`).

use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::SocketAddr;

/// Connections a receiver's TCP listener queues before it accepts them.
const TCP_BACKLOG: i32 = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Transport {
    Udp,
    Tcp,
}

/// Opens a socket on `address` that does not block. One for IPv6 only never takes the IPv4 port
/// from its neighbour.
pub(super) fn open_port(
    transport: Transport,
    address: SocketAddr,
    is_ipv6_only: bool,
) -> io::Result<Socket> {
    let (kind, protocol) = match transport {
        Transport::Udp => (Type::DGRAM, Protocol::UDP),
        Transport::Tcp => (Type::STREAM, Protocol::TCP),
    };
    let socket = Socket::new(Domain::for_address(address), kind, Some(protocol))?;
    if is_ipv6_only {
        socket.set_only_v6(true)?;
    }
    if transport == Transport::Tcp {
        socket.set_reuse_address(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    if transport == Transport::Tcp {
        socket.listen(TCP_BACKLOG)?;
    }
    Ok(socket)
}
