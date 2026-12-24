//! Opens the ports of the receivers, those below 1024 too.
//!
//! On Linux a port below 1024 is for root, and the probe runs as another user. The program
//! `oneuptime-open-port` beside it has that one privilege (`cap_net_bind_service`): it opens the
//! port and hands the open socket over. The probe has no privilege itself, because Kerberos
//! ignores `KRB5CCNAME` in a program that has one, and SQL Server monitors sign in with it.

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
fn open_socket(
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

/// Opens a socket as [`open_socket`] does, with the help of the program beside the probe when
/// this user may not open the port.
pub(super) async fn open_port(
    transport: Transport,
    address: SocketAddr,
    is_ipv6_only: bool,
) -> io::Result<Socket> {
    match open_socket(transport, address, is_ipv6_only) {
        #[cfg(target_os = "linux")]
        Err(refused) if refused.kind() == io::ErrorKind::PermissionDenied => {
            let Ok(probe) = std::env::current_exe() else {
                return Err(refused);
            };
            let program = probe.with_file_name(handover::PROGRAM);
            let opened = handover::open_through(&program, transport, address, is_ipv6_only).await;
            opened.unwrap_or(Err(refused))
        }
        opened => opened,
    }
}

/// How the open socket comes from the program to the probe: over a pair of Unix sockets, one of
/// which is the program's standard input.
#[cfg(target_os = "linux")]
pub mod handover {
    use super::{open_socket, Transport};
    use rustix::net::{
        recvmsg, sendmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags,
        SendAncillaryBuffer, SendAncillaryMessage, SendFlags,
    };
    use socket2::Socket;
    use std::io::{self, IoSlice, IoSliceMut};
    use std::mem::MaybeUninit;
    use std::net::SocketAddr;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::process::{ExitCode, Stdio};
    use std::time::Duration;
    use tokio::process::Command;

    pub(super) const PROGRAM: &str = "oneuptime-open-port";

    /// How long the program may take.
    const OPENS_WITHIN: Duration = Duration::from_secs(10);

    /// What the program does with its arguments, such as `udp 0.0.0.0:162` or
    /// `tcp [::]:514 ipv6-only`. It ends with the number of the system's error when it cannot
    /// open the port.
    pub fn open_and_hand_over(arguments: &[String]) -> ExitCode {
        let handed_over = open_asked(arguments).and_then(|socket| send(&io::stdin(), &socket));
        let Err(error) = handed_over else {
            return ExitCode::SUCCESS;
        };
        eprintln!("{error}");
        let number = error
            .raw_os_error()
            .and_then(|code| u8::try_from(code).ok());
        ExitCode::from(number.unwrap_or(u8::MAX))
    }

    fn open_asked(arguments: &[String]) -> io::Result<Socket> {
        let usage = || {
            let usage = format!("Usage: {PROGRAM} udp|tcp ADDRESS:PORT [ipv6-only]");
            io::Error::new(io::ErrorKind::InvalidInput, usage)
        };
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let (transport, address, is_ipv6_only) = match arguments[..] {
            [transport, address] => (transport, address, false),
            [transport, address, "ipv6-only"] => (transport, address, true),
            _ => return Err(usage()),
        };
        let transport = match transport {
            "udp" => Transport::Udp,
            "tcp" => Transport::Tcp,
            _ => return Err(usage()),
        };
        let address = address.parse().map_err(|_| usage())?;
        open_socket(transport, address, is_ipv6_only)
    }

    /// Has `program` open a port. None when it did not start or did not answer, which says
    /// nothing of the port.
    pub async fn open_through(
        program: &Path,
        transport: Transport,
        address: SocketAddr,
        is_ipv6_only: bool,
    ) -> Option<io::Result<Socket>> {
        let (ours, theirs) = UnixStream::pair().ok()?;
        let mut command = Command::new(program);
        command
            .arg(match transport {
                Transport::Udp => "udp",
                Transport::Tcp => "tcp",
            })
            .arg(address.to_string())
            .args(is_ipv6_only.then_some("ipv6-only"))
            .env_clear()
            .stdin(OwnedFd::from(theirs))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let ended = tokio::time::timeout(OPENS_WITHIN, command.status()).await;
        match ended.ok()?.ok()?.code()? {
            0 => receive(&ours).map(Ok),
            number if number == i32::from(u8::MAX) => None,
            number => Some(Err(io::Error::from_raw_os_error(number))),
        }
    }

    fn send(to: &impl AsFd, socket: &Socket) -> io::Result<()> {
        let sockets = [socket.as_fd()];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        ancillary.push(SendAncillaryMessage::ScmRights(&sockets));
        // A socket travels beside data only: one octet that nobody reads.
        sendmsg(
            to,
            &[IoSlice::new(&[0])],
            &mut ancillary,
            SendFlags::empty(),
        )?;
        Ok(())
    }

    fn receive(from: &UnixStream) -> Option<Socket> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut space);
        let mut octet = [0; 1];
        let flags = RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT;
        recvmsg(
            from,
            &mut [IoSliceMut::new(&mut octet)],
            &mut ancillary,
            flags,
        )
        .ok()?;
        let mut messages = ancillary.drain();
        let socket: OwnedFd = messages.find_map(|message| match message {
            RecvAncillaryMessage::ScmRights(mut sockets) => sockets.next(),
            _ => None,
        })?;
        Some(Socket::from(socket))
    }
}
