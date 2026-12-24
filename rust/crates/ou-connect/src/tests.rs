use super::*;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::time::{sleep, timeout};

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// What an address of a test does.
#[derive(Clone, Copy)]
enum Does {
    /// It answers after this time.
    Answer(Duration),
    /// It refuses, as a machine that runs without the server does.
    Refuse,
    /// Nothing leads there.
    LeadNowhere,
    /// Nothing is ever heard of it.
    StaySilent,
}

const NOW: Duration = Duration::ZERO;

/// The addresses 192.0.2.1, 192.0.2.2 and so on, that do `each` in turn, and what was tried when.
struct Addresses {
    each: Vec<Does>,
    tried: Arc<Mutex<Vec<(u8, u128)>>>,
    began: Instant,
}

impl Addresses {
    fn that(each: &[Does]) -> Self {
        Self {
            each: each.to_vec(),
            tried: Arc::default(),
            began: Instant::now(),
        }
    }

    fn all(&self) -> Vec<SocketAddr> {
        let one = |number| SocketAddr::from(([192, 0, 2, number], 443));
        (1..).take(self.each.len()).map(one).collect()
    }

    fn connect_to(&self, address: SocketAddr) -> impl Future<Output = io::Result<SocketAddr>> {
        let number = match address.ip() {
            std::net::IpAddr::V4(ip) => ip.octets()[3],
            std::net::IpAddr::V6(_) => 0,
        };
        let does = self.each.get(usize::from(number) - 1).copied();
        let mut tried = self.tried.lock().unwrap_or_else(PoisonError::into_inner);
        tried.push((number, self.began.elapsed().as_millis()));
        async move {
            match does {
                Some(Does::Answer(after)) => {
                    sleep(after).await;
                    Ok(address)
                }
                Some(Does::Refuse) => Err(io::ErrorKind::ConnectionRefused.into()),
                Some(Does::LeadNowhere) => Err(io::ErrorKind::NetworkUnreachable.into()),
                Some(Does::StaySilent) | None => std::future::pending().await,
            }
        }
    }

    /// What connecting to them comes to for a caller that gives up after `limit`, if it says so.
    async fn connected(&self, limit: Option<Duration>) -> Result<SocketAddr, String> {
        let (addresses, given_up_at) = (self.all(), limit.map(|limit| self.began + limit));
        let connected = connect_in_turn(&addresses, given_up_at, |to| self.connect_to(to));
        connected.await.map_err(|unreached| {
            let whose = Whose::Server;
            NotConnected { unreached, whose }.to_string()
        })
    }

    /// The last number of each address that was tried, with the milliseconds after which.
    fn tried(&self) -> Vec<(u8, u128)> {
        let tried = self.tried.lock().unwrap_or_else(PoisonError::into_inner);
        tried.clone()
    }
}

fn seconds(count: f64) -> Duration {
    Duration::from_secs_f64(count)
}

#[tokio::test(start_paused = true)]
async fn the_next_address_is_tried_when_one_says_nothing_or_fails() -> TestResult {
    use Does::{Answer, LeadNowhere, Refuse, StaySilent};
    let addresses = Addresses::that(&[StaySilent, Answer(NOW)]);
    assert_eq!(
        addresses.connected(None).await?.to_string(),
        "192.0.2.2:443"
    );
    assert_eq!(addresses.tried(), [(1, 0), (2, 500)]);

    let addresses = Addresses::that(&[Refuse, LeadNowhere, Answer(NOW)]);
    assert_eq!(
        addresses.connected(None).await?.to_string(),
        "192.0.2.3:443"
    );
    assert_eq!(addresses.tried(), [(1, 0), (2, 0), (3, 0)]);

    // One that answers in its time is the only one connected to.
    let addresses = Addresses::that(&[Answer(seconds(0.4)), Answer(NOW)]);
    assert_eq!(
        addresses.connected(None).await?.to_string(),
        "192.0.2.1:443"
    );
    assert_eq!(addresses.tried(), [(1, 0)]);
    Ok(())
}

/// The only address of a mail server that works may need longer than the half second: a packet
/// that is lost is sent again after a second.
#[tokio::test(start_paused = true)]
async fn a_slow_address_is_not_given_up_for_a_dead_one() -> TestResult {
    use Does::{Answer, LeadNowhere, Refuse, StaySilent};
    for other in [LeadNowhere, Refuse, StaySilent] {
        let addresses = Addresses::that(&[Answer(seconds(3.2)), other]);
        assert_eq!(
            addresses.connected(None).await?.to_string(),
            "192.0.2.1:443"
        );
        assert_eq!(addresses.began.elapsed(), seconds(3.2));
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn addresses_that_all_refuse_are_each_asked_once() {
    let addresses = Addresses::that(&[Does::Refuse; 3]);
    let words = addresses.connected(None).await;
    assert_eq!(
        words,
        Err(
            "192.0.2.1:443: connection refused; 192.0.2.2:443: connection refused; \
             192.0.2.3:443: connection refused"
                .to_string()
        )
    );
    assert_eq!(addresses.tried(), [(1, 0), (2, 0), (3, 0)]);
}

/// Whoever reads the error learns of each address why it was not connected to.
#[tokio::test(start_paused = true)]
async fn a_refusal_ends_the_wait_for_an_address_that_says_nothing() {
    use Does::{Refuse, StaySilent};
    for (each, limit, ends_after, words) in [
        (
            [StaySilent, Refuse],
            None,
            5.5,
            "192.0.2.1:443: no answer within 5.5 seconds; 192.0.2.2:443: connection refused",
        ),
        (
            [Refuse, StaySilent],
            None,
            5.0,
            "192.0.2.1:443: connection refused; 192.0.2.2:443: no answer within 5.0 seconds",
        ),
        // The caller gives up before that, and is told a little earlier.
        (
            [StaySilent, Refuse],
            Some(1.5),
            1.35,
            "192.0.2.1:443: no answer within 1.4 seconds; 192.0.2.2:443: connection refused",
        ),
        (
            [Refuse, StaySilent],
            Some(3.0),
            2.8,
            "192.0.2.1:443: connection refused; 192.0.2.2:443: no answer within 2.8 seconds",
        ),
    ] {
        let addresses = Addresses::that(&each);
        let told = addresses.connected(limit.map(seconds)).await;
        assert_eq!(told, Err(words.to_string()));
        let took = addresses.began.elapsed().as_secs_f64();
        assert!((took - ends_after).abs() < 0.01, "{words} after {took}");
    }
}

/// Every address has its turn in the time there is.
#[tokio::test(start_paused = true)]
async fn addresses_share_the_time_the_caller_has() -> TestResult {
    use Does::{Answer, StaySilent};
    let each = [StaySilent, StaySilent, StaySilent, Answer(seconds(0.1))];
    let addresses = Addresses::that(&each);
    let connected = addresses.connected(Some(seconds(1.0))).await?;
    assert_eq!(connected.to_string(), "192.0.2.4:443");
    assert_eq!(addresses.tried(), [(1, 0), (2, 225), (3, 450), (4, 675)]);
    Ok(())
}

/// Nobody has said anything that is worth more than the caller's own words for it.
#[tokio::test(start_paused = true)]
async fn addresses_that_say_nothing_are_waited_for_as_long_as_the_caller_does() {
    use Does::{LeadNowhere, StaySilent};
    let a_minute = seconds(60.0);
    for (each, limit) in [
        ([StaySilent, StaySilent], None),
        ([StaySilent, StaySilent], Some(seconds(10.0))),
        // An address the network has no way to says nothing about the server.
        ([LeadNowhere, StaySilent], None),
    ] {
        let addresses = Addresses::that(&each);
        let waited = timeout(a_minute, addresses.connected(limit)).await;
        assert!(waited.is_err(), "{waited:?}");
    }
    let addresses = Addresses::that(&[LeadNowhere, StaySilent]);
    let told = timeout(a_minute, addresses.connected(Some(seconds(10.0)))).await;
    let words = "192.0.2.1:443: network unreachable; 192.0.2.2:443: no answer within 9.8 seconds";
    assert_eq!(told, Ok(Err(words.to_string())));
}

/// A server that does not answer is not mistaken for a machine without IPv6.
#[test]
fn the_address_that_says_the_most_refused_or_was_on_the_way() {
    use io::ErrorKind::{AddrNotAvailable, ConnectionRefused, NetworkUnreachable, TimedOut};
    let address = SocketAddr::from(([192, 0, 2, 1], 443));
    let of = |errors: Vec<io::Error>| {
        let failed = errors.into_iter().map(|error| Unreached { address, error });
        most_telling(failed).map(|one| one.error.kind())
    };
    for (kinds, expected) in [
        (vec![ConnectionRefused, TimedOut], Some(ConnectionRefused)),
        (vec![TimedOut, NetworkUnreachable], Some(TimedOut)),
        (vec![NetworkUnreachable, TimedOut], Some(TimedOut)),
        (vec![TimedOut, AddrNotAvailable], Some(TimedOut)),
        (vec![NetworkUnreachable], Some(NetworkUnreachable)),
        (vec![], None),
    ] {
        assert_eq!(of(kinds.into_iter().map(Into::into).collect()), expected);
    }
    let switched_off = io::Error::from_raw_os_error(NO_SUCH_FAMILY);
    assert_eq!(of(vec![TimedOut.into(), switched_off]), Some(TimedOut));
}

/// The families in turn, each address once, and an IPv6 address with its zone.
#[test]
fn addresses_are_tried_in_nodes_order() -> TestResult {
    let zone = SocketAddr::from(std::net::SocketAddrV6::new("fe80::1".parse()?, 25, 0, 3));
    let [one, two, three]: [SocketAddr; 3] = [
        "192.0.2.1:25".parse()?,
        "192.0.2.2:25".parse()?,
        "192.0.2.3:25".parse()?,
    ];
    assert_eq!(
        in_nodes_order([one, two, one, three, zone]),
        [one, zone, two, three]
    );
    assert_eq!(in_nodes_order([zone, one, two]), [zone, one, two]);
    assert!(in_nodes_order([]).is_empty());
    Ok(())
}

/// What an HTTP library says of an address it did not connect to: the system's error is behind it.
#[derive(Debug)]
struct ConnectError(io::Error);

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("tcp connect error")
    }
}

impl Error for ConnectError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

/// An HTTP library's connector: it asks the client's resolver, which finds `found`, once for each
/// connection, and connects to the first address it is given.
struct Library<'a> {
    whose: Whose,
    addresses: &'a Addresses,
    looked_up: Mutex<u32>,
}

impl Library<'_> {
    async fn connect(&self) -> Result<SocketAddr, BoxError> {
        let look_up = async {
            *self
                .looked_up
                .lock()
                .unwrap_or_else(PoisonError::into_inner) += 1;
            let without_port = |address: SocketAddr| SocketAddr::new(address.ip(), 0);
            Ok::<_, io::Error>(self.addresses.all().into_iter().map(without_port).collect())
        };
        let found = addresses_for(self.whose, look_up).await?;
        let first = found.first().ok_or("no address")?;
        let connected = self.addresses.connect_to(*first).await;
        connected.map_err(|error| ConnectError(error).into())
    }
}

/// What a request with this `limit` gets from a server whose addresses do `each`.
async fn requested(
    whose: Whose,
    each: &[Does],
    limit: Duration,
) -> (Result<SocketAddr, BoxError>, Vec<(u8, u128)>) {
    let addresses = Addresses::that(each);
    let library = Library {
        whose,
        addresses: &addresses,
        looked_up: Mutex::default(),
    };
    let opened = given_up_after(limit, one_by_one(443, || library.connect())).await;
    let looked_up = library.looked_up.into_inner();
    assert_eq!(looked_up.unwrap_or_else(PoisonError::into_inner), 1);
    (opened, addresses.tried())
}

#[tokio::test(start_paused = true)]
async fn an_http_client_is_given_one_address_at_a_time() -> TestResult {
    use Does::{Answer, Refuse, StaySilent};
    let limit = seconds(10.0);
    let (opened, tried) = requested(Whose::Server, &[StaySilent, Answer(NOW)], limit).await;
    assert_eq!(opened?.to_string(), "192.0.2.2:443");
    assert_eq!(tried, [(1, 0), (2, 500)]);

    let (opened, tried) = requested(Whose::Server, &[StaySilent, Refuse], seconds(1.5)).await;
    let error = opened.err().ok_or("connected")?;
    let told = NotConnected::inside(&*error).ok_or("no addresses named")?;
    let words = "192.0.2.1:443: no answer within 1.4 seconds; 192.0.2.2:443: connection refused";
    assert_eq!(told.to_string(), words);
    assert_eq!(told.unreached().len(), 2);
    let kind = error.downcast_ref::<io::Error>().map(io::Error::kind);
    assert_eq!(kind, Some(io::ErrorKind::ConnectionRefused));
    assert_eq!(tried, [(1, 0), (2, 500)]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_request_knows_how_long_it_is_waited_for() {
    assert_eq!(time_left(), None);
    let limit = seconds(2.0);
    assert_eq!(
        given_up_after(limit, async { time_left() }).await,
        Some(limit)
    );
    let forever = given_up_after(Duration::MAX, async { time_left() });
    assert_eq!(forever.await, None);
}

/// The library's own error of a server that has one address stays what it was.
#[tokio::test(start_paused = true)]
async fn a_single_address_fails_as_the_library_says() -> TestResult {
    let (opened, tried) = requested(Whose::Server, &[Does::Refuse], seconds(10.0)).await;
    let error = opened.err().ok_or("connected")?;
    assert_eq!(error.to_string(), "tcp connect error");
    assert_eq!(tried, [(1, 0)]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_addresses_of_the_outbound_proxy_are_not_told() -> TestResult {
    let (opened, _) = requested(Whose::Proxy, &[Does::Refuse; 2], seconds(10.0)).await;
    let error = opened.err().ok_or("connected")?;
    let told = NotConnected::inside(&*error).ok_or("not of its addresses")?;
    assert!(told.is_of_the_proxy());
    assert_eq!(told.to_string(), "connection refused");
    Ok(())
}

/// A client whose library connects by itself, the agent's and the CLI's, is given all of them.
#[tokio::test]
async fn a_resolver_answers_all_addresses_to_anyone_else() -> TestResult {
    let found: Vec<SocketAddr> = vec!["192.0.2.1:0".parse()?, "192.0.2.2:0".parse()?];
    let look_up = async { Ok::<_, io::Error>(found.clone()) };
    assert_eq!(addresses_for(Whose::Server, look_up).await?, found);
    let not_found = async { Err(io::Error::from(io::ErrorKind::NotFound)) };
    assert!(addresses_for(Whose::Server, not_found).await.is_err());
    Ok(())
}

/// What is told of a connection that begins with `sent` and on which `pieces` come in.
fn told_of(sent: &[u8], pieces: &[&[u8]]) -> Option<String> {
    let mut tunnel = Tunnel::default();
    tunnel.sending(sent);
    let error = pieces.iter().find_map(|piece| tunnel.received(piece).err());
    let refused = error
        .as_ref()
        .and_then(|error| TunnelRefused::inside(error));
    refused.map(ToString::to_string)
}

#[test]
fn what_a_proxy_answers_that_opens_no_connection_is_told() {
    let asked = b"CONNECT api.example.com:443 HTTP/1.1\r\nHost: api.example.com:443\r\n\r\n";
    for (pieces, answer) in [
        (
            &[&b"HTTP/1.1 403 Forbidden\r\n\r\n"[..]][..],
            "403 Forbidden",
        ),
        // It comes in as the network has it. The proxy's own words are not told.
        (
            &[b"HTTP/1.0 50", b"2 proxy.internal is", b" busy\r\n\r\n"],
            "502 Bad Gateway",
        ),
        (&[b"HTTP/1.1 460 Blocked\r\n\r\n"], "460"),
    ] {
        let told = Some(format!("the outbound proxy answered {answer}"));
        assert_eq!(told_of(asked, pieces), told);
    }
    // The library tells of these by itself.
    for answer in [
        &b"HTTP/1.1 200 Connection established\r\n\r\n"[..],
        b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n",
        b"SSH-2.0-OpenSSH_9.6\r\n",
        b"HTTP/1.1 4",
        b"",
    ] {
        assert_eq!(told_of(asked, &[answer]), None);
    }
    // A server's answer to a request is for whoever sent that.
    let forbidden = b"HTTP/1.1 403 Forbidden\r\n\r\n";
    let request = b"GET / HTTP/1.1\r\nHost: api.example.com\r\n\r\n";
    assert_eq!(told_of(request, &[forbidden]), None);
    assert_eq!(told_of(b"", &[forbidden]), None);
}
