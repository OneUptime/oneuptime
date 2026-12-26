//! Opening the port a program answers on, for whoever asks over IPv4 or IPv6 ([`listen`]).

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::net::{TcpListener, TcpSocket};

/// How many connections may wait to be accepted, as many as with [`TcpListener::bind`].
const MOST_WAITING: u32 = 1024;

/// Opens `port` on `host`: an IPv4 or IPv6 address, in brackets or not, or a name this host can
/// look up.
///
/// `::` ([`ou_config::EVERY_ADDRESS`]) answers over IPv4 as well, also on a system that keeps
/// the two apart by itself, and over IPv4 alone where the host has no IPv6. Who comes over IPv4
/// then has an address such as `::ffff:192.0.2.1`; [`IpAddr::to_canonical`] gives its own.
pub async fn listen(host: &str, port: u16) -> io::Result<TcpListener> {
    let host = host.trim();
    let address = host
        .strip_prefix('[')
        .and_then(|inside| inside.strip_suffix(']'))
        .unwrap_or(host);
    if address.parse() != Ok(IpAddr::V6(Ipv6Addr::UNSPECIFIED)) {
        return TcpListener::bind((address, port)).await;
    }
    match on_every_address(port) {
        Ok(listener) => Ok(listener),
        Err(error) => {
            let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await?;
            tracing::info!(port, %error, "The port is open for IPv4 only: this host does not open it for IPv6.");
            Ok(listener)
        }
    }
}

/// `port` on `host` as people write it: `127.0.0.1:3002`, `[::]:3002`.
pub fn address(host: &str, port: u16) -> String {
    match host.parse::<Ipv6Addr>() {
        Ok(ip) => SocketAddr::from((ip, port)).to_string(),
        Err(_) => format!("{host}:{port}"),
    }
}

fn on_every_address(port: u16) -> io::Result<TcpListener> {
    let socket = TcpSocket::new_v6()?;
    socket2::SockRef::from(&socket).set_only_v6(false)?;
    // As `TcpListener::bind` has it: a program that starts again gets its port back at once.
    if cfg!(not(windows)) {
        socket.set_reuseaddr(true)?;
    }
    socket.bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)))?;
    socket.listen(MOST_WAITING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::EVERY_ADDRESS;
    use std::time::Duration;
    use tokio::net::TcpStream;

    /// Whether `port` takes a connection at the loopback address `ip`.
    async fn answers(ip: IpAddr, port: u16) -> bool {
        let connecting = TcpStream::connect((ip, port));
        matches!(
            tokio::time::timeout(Duration::from_secs(5), connecting).await,
            Ok(Ok(_))
        )
    }

    fn has_ipv6() -> bool {
        let here = std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok();
        if !here {
            eprintln!("not asked over IPv6: this host has none");
        }
        here
    }

    const IPV4: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
    const IPV6: IpAddr = IpAddr::V6(Ipv6Addr::LOCALHOST);

    #[test]
    fn an_address_is_shown_as_people_write_it() {
        assert_eq!(address("127.0.0.1", 80), "127.0.0.1:80");
        assert_eq!(address("::", 80), "[::]:80");
        assert_eq!(address("[::1]", 80), "[::1]:80");
        assert_eq!(address("localhost", 80), "localhost:80");
    }

    #[tokio::test]
    async fn every_address_answers_over_ipv4_and_over_ipv6() -> io::Result<()> {
        for host in [EVERY_ADDRESS, "[::]", " :: ", "0:0:0:0:0:0:0:0"] {
            let listener = listen(host, 0).await?;
            let port = listener.local_addr()?.port();
            assert!(answers(IPV4, port).await, "{host:?} over IPv4");
            if has_ipv6() {
                assert!(answers(IPV6, port).await, "{host:?} over IPv6");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_address_that_is_named_is_the_only_one_that_answers() -> io::Result<()> {
        for host in ["127.0.0.1", "[127.0.0.1]", "0.0.0.0"] {
            let listener = listen(host, 0).await?;
            let port = listener.local_addr()?.port();
            assert!(answers(IPV4, port).await, "{host:?} over IPv4");
            assert!(!answers(IPV6, port).await, "{host:?} over IPv6");
        }
        if has_ipv6() {
            for host in ["::1", "[::1]"] {
                let listener = listen(host, 0).await?;
                let port = listener.local_addr()?.port();
                assert!(answers(IPV6, port).await, "{host:?} over IPv6");
                assert!(!answers(IPV4, port).await, "{host:?} over IPv4");
            }
        }
        let named = listen("localhost", 0).await?;
        assert!(named.local_addr()?.ip().is_loopback());
        assert!(listen("", 0).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn where_the_port_does_not_open_for_ipv6_it_answers_over_ipv4() -> io::Result<()> {
        // Another program has the port, for IPv6 alone: as good as a host without IPv6.
        let Ok(other) = TcpSocket::new_v6() else {
            eprintln!("not asked: this host has no IPv6");
            return Ok(());
        };
        socket2::SockRef::from(&other).set_only_v6(true)?;
        other.bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)))?;
        let other = other.listen(1)?;
        let port = other.local_addr()?.port();

        let listener = listen(EVERY_ADDRESS, port).await?;
        assert_eq!(
            listener.local_addr()?,
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))
        );
        assert!(answers(IPV4, port).await);
        // And one that another program has for both is refused.
        assert_eq!(
            listen(EVERY_ADDRESS, port).await.err().map(|e| e.kind()),
            Some(io::ErrorKind::AddrInUse)
        );
        Ok(())
    }
}
