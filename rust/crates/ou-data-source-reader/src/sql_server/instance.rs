//! A named instance of SQL Server answers at a port of its own. The SQL Server Browser of its
//! server says which, at UDP port 1434.

use futures::stream::{FuturesUnordered, StreamExt as _};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::timeout;

const BROWSER_PORT: u16 = 1434;
/// Asks for each instance of the server.
const EVERY_INSTANCE: [u8; 1] = [0x02];
/// The kind of an answer and its length stand before its text.
const HEADER_LENGTH: usize = 3;
/// How often one address is asked, and how long each time: a datagram may be lost.
const TRIES: usize = 4;
const WAIT: Duration = Duration::from_secs(2);

/// A server's name, and the instance that stands after its backslash.
pub fn server_and_instance(name: &str) -> (&str, Option<&str>) {
    let (server, instance) = name.split_once('\\').unwrap_or((name, ""));
    (
        server,
        Some(instance).filter(|instance| !instance.is_empty()),
    )
}

/// The port of `instance`, as the first of the server's `addresses` that answers says it.
///
/// # Errors
///
/// None of them answered, or none has an instance of this name.
pub async fn instance_port(
    server: &str,
    instance: &str,
    addresses: &[IpAddr],
) -> Result<u16, String> {
    let mut answers: FuturesUnordered<_> = addresses.iter().map(|at| ask(*at)).collect();
    let mut failure = format!("Failed to get response from SQL Server Browser on {server}");
    while let Some(answer) = answers.next().await {
        match answer.map(|answer| port_in(&answer, instance)) {
            Some(Some(port)) => return Ok(port),
            Some(None) => failure = format!("Port for {instance} not found in {server}"),
            None => {}
        }
    }
    Err(failure)
}

/// What the Browser at `address` answers.
async fn ask(address: IpAddr) -> Option<Vec<u8>> {
    let own: IpAddr = match address {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    // A connected socket hears nobody else.
    let socket = UdpSocket::bind((own, 0)).await.ok()?;
    socket.connect((address, BROWSER_PORT)).await.ok()?;
    let mut answer = vec![0; usize::from(u16::MAX)];
    for _ in 0..TRIES {
        socket.send(&EVERY_INSTANCE).await.ok()?;
        if let Ok(length) = timeout(WAIT, socket.recv(&mut answer)).await {
            // An error says that nobody listens there.
            answer.truncate(length.ok()?);
            return Some(answer);
        }
    }
    None
}

/// The TCP port of `instance` in an answer: `ServerName;S;InstanceName;I;...;tcp;P;;ServerName;...`
fn port_in(answer: &[u8], instance: &str) -> Option<u16> {
    let text = String::from_utf8_lossy(answer.get(HEADER_LENGTH..)?);
    text.split(";;").find_map(|one| {
        let parts: Vec<&str> = one.split(';').collect();
        let (pairs, _) = parts.as_chunks::<2>();
        let value_of = |name: &str| {
            let mut pairs = pairs.iter();
            pairs.find_map(|[key, value]| (*key == name).then_some(*value))
        };
        value_of("InstanceName").filter(|name| name.eq_ignore_ascii_case(instance))?;
        value_of("tcp")?.parse().ok().filter(|port| *port > 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "ServerName;SQL01;InstanceName;MSSQLSERVER;IsClustered;No;Version;16.0.1000.6;tcp;1433;;ServerName;SQL01;InstanceName;REPORTS;IsClustered;No;Version;16.0.1000.6;tcp;49172;np;\\\\SQL01\\pipe\\MSSQL$REPORTS\\sql\\query;;ServerName;SQL01;InstanceName;PIPES;IsClustered;No;Version;16.0.1000.6;;";

    fn answer(text: &str) -> Vec<u8> {
        let mut answer = vec![0x05];
        answer.extend_from_slice(&(text.len() as u16).to_le_bytes());
        answer.extend_from_slice(text.as_bytes());
        answer
    }

    #[test]
    fn a_name_may_hold_an_instance() {
        for (name, server, instance) in [
            ("sql01", "sql01", None),
            ("sql01\\REPORTS", "sql01", Some("REPORTS")),
            ("sql01\\", "sql01", None),
            ("", "", None),
        ] {
            assert_eq!(server_and_instance(name), (server, instance));
        }
    }

    #[test]
    fn an_instance_has_the_port_its_server_names() {
        for (instance, port) in [
            ("REPORTS", Some(49172)),
            ("reports", Some(49172)),
            ("MSSQLSERVER", Some(1433)),
            // It answers over no TCP port at all.
            ("PIPES", None),
            ("SQL01", None),
        ] {
            assert_eq!(port_in(&answer(ANSWER), instance), port, "{instance}");
        }
        assert_eq!(port_in(&[], "REPORTS"), None);
        assert_eq!(port_in(&answer("ServerName;SQL01"), "REPORTS"), None);
    }

    /// Addresses of this test process alone, so that each test has the Browser's port to itself.
    fn own_address(last: u8) -> IpAddr {
        let id = std::process::id();
        Ipv4Addr::new(127, (id >> 8) as u8 | 1, id as u8, last).into()
    }

    #[tokio::test]
    async fn the_first_address_that_answers_says_the_port() -> Result<(), String> {
        let (silent, server) = (own_address(1), own_address(2));
        let browser = UdpSocket::bind((server, BROWSER_PORT))
            .await
            .map_err(|error| error.to_string())?;
        tokio::spawn(async move {
            let mut asked = [0; 16];
            while let Ok((length, from)) = browser.recv_from(&mut asked).await {
                if asked[..length] == EVERY_INSTANCE {
                    let _ = browser.send_to(&answer(ANSWER), from).await;
                }
            }
        });
        let both = [silent, server];
        assert_eq!(instance_port("sql01", "REPORTS", &both).await, Ok(49172));
        assert_eq!(
            instance_port("sql01", "OTHER", &both).await,
            Err("Port for OTHER not found in sql01".to_string())
        );
        assert_eq!(
            instance_port("sql01", "REPORTS", &[silent]).await,
            Err("Failed to get response from SQL Server Browser on sql01".to_string())
        );
        Ok(())
    }
}
