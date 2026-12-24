//! The names that a scan's hosts get by reverse DNS, asked of DNS servers on this machine: above
//! all when the first server of the probe is down (#18318). The cases are Node's.

use super::*;
use crate::test_support::{dns_name, dns_question, dns_reply, BoxError, FakeDns};

type TestResult = Result<(), BoxError>;

const SERVER_FAILURE: u16 = 2;
const NO_SUCH_NAME: u16 = 3;
const REFUSED: u16 = 5;

/// What a DNS server says of an address.
enum Says {
    Name(String),
    Code(u16),
    Nothing,
}

/// A DNS server that says `says(address, times)` when it is asked for an address, the `times`th
/// time for this one.
async fn server(
    says: impl Fn(&str, usize) -> Says + Send + Sync + 'static,
) -> std::io::Result<FakeDns> {
    let asked = Mutex::new(HashMap::<String, usize>::new());
    FakeDns::start_replying(move |query| {
        let address = asked_address(query);
        let times = {
            let mut asked = asked.lock();
            let times = asked.entry(address.clone()).or_default();
            *times += 1;
            *times
        };
        let answer = match says(&address, times) {
            Says::Name(name) => dns_reply(query, 0, &[(None, DNS_PTR_TYPE, 60, dns_name(&name))]),
            Says::Code(code) => dns_reply(query, code, &[]),
            Says::Nothing => return Vec::new(),
        };
        vec![answer]
    })
    .await
}

/// A server that gives every address its name.
async fn naming_server() -> std::io::Result<FakeDns> {
    server(|address, _| Says::Name(name_of(address))).await
}

/// A server that never answers.
async fn silent_server() -> std::io::Result<FakeDns> {
    server(|_, _| Says::Nothing).await
}

/// A server that knows no private address, and names those of 198.51.100.0/24.
async fn public_server() -> std::io::Result<FakeDns> {
    server(|address, _| match address.starts_with("198.51.100.") {
        true => Says::Name(name_of(address)),
        false => Says::Code(NO_SUCH_NAME),
    })
    .await
}

/// An address on which no DNS server listens.
fn closed_port() -> std::io::Result<SocketAddr> {
    std::net::UdpSocket::bind("127.0.0.1:0")?.local_addr()
}

fn name_of(address: &str) -> String {
    format!("host-{}.example.com", address.replace('.', "-"))
}

/// The address whose name `query` asks for.
fn asked_address(query: &[u8]) -> String {
    let question = dns_question(query);
    let mut octets: Vec<&str> = question.split('.').take(4).collect();
    octets.reverse();
    octets.join(".")
}

/// How many times `server` was asked for each address.
fn times_asked(server: &FakeDns) -> BTreeMap<String, usize> {
    let mut times = BTreeMap::new();
    for query in server.queries() {
        *times.entry(asked_address(&query)).or_default() += 1;
    }
    times
}

fn each_asked(addresses: &[String], times: usize) -> BTreeMap<String, usize> {
    addresses.iter().map(|ip| (ip.clone(), times)).collect()
}

/// The hosts `1` to `count` of a network.
fn hosts_of(network: &str, count: usize) -> Vec<String> {
    (1..=count)
        .map(|host| format!("{network}.{host}"))
        .collect()
}

/// A pass over addresses, and what it left on their hosts.
struct Pass {
    outcome: ReverseDnsOutcome,
    names: BTreeMap<String, String>,
    statuses: BTreeMap<String, String>,
}

impl Pass {
    /// How many addresses have no name for each reason.
    fn reasons(&self) -> BTreeMap<&str, usize> {
        let mut reasons = BTreeMap::new();
        for status in self.statuses.values() {
            *reasons.entry(status.as_str()).or_default() += 1;
        }
        reasons
    }

    /// Whether each of `addresses` got the name that is its own.
    fn has_named(&self, addresses: &[String]) -> bool {
        let is_named = |ip: &String| self.names.get(ip) == Some(&name_of(ip));
        addresses.iter().all(is_named)
    }
}

/// The time limits are the shipped ones divided by eight.
fn config(servers: &[SocketAddr]) -> ReverseDnsConfig {
    ReverseDnsConfig {
        servers_override: Some(servers.to_vec()),
        hosts_file_override: Some("/nonexistent/hosts".into()),
        timeout_ms: DEFAULT_REVERSE_DNS_TIMEOUT_MS / 8,
        retry_timeout_ms: DEFAULT_REVERSE_DNS_RETRY_TIMEOUT_MS / 8,
        ..ReverseDnsConfig::default()
    }
}

async fn pass(addresses: &[String], config: &ReverseDnsConfig) -> Pass {
    let mut hosts: Vec<DiscoveredHost> = addresses
        .iter()
        .map(|ip| DiscoveredHost::ping_only(ip.clone()))
        .collect();
    let outcome = attach_reverse_dns_hostnames(&mut hosts, config).await;
    let (mut names, mut statuses) = (BTreeMap::new(), BTreeMap::new());
    for host in hosts {
        // A host has its name, or the reason why it has none.
        assert_ne!(
            host.dns_hostname.is_some(),
            host.dns_hostname_status.is_some(),
            "{}",
            host.ip_address
        );
        names.extend(
            host.dns_hostname
                .map(|name| (host.ip_address.clone(), name)),
        );
        statuses.extend(host.dns_hostname_status.map(|why| (host.ip_address, why)));
    }
    let pass = Pass {
        outcome,
        names,
        statuses,
    };
    // The counts say the same as the hosts.
    let reasons = pass.reasons();
    let of = |status: &str| reasons.get(status).copied().unwrap_or(0);
    let skipped = of("skipped-time-budget") + of("skipped-no-resolver");
    let answered = of("no-record") + of("unusable-name");
    let failed = pass.statuses.len() - skipped - answered;
    assert_eq!(pass.outcome.not_looked_up_count, skipped);
    assert_eq!(pass.outcome.failed_address_count, failed);
    assert_eq!(pass.outcome.named_address_count, pass.names.len());
    pass
}

#[tokio::test]
async fn a_second_server_names_the_hosts_when_the_first_is_silent_or_gone() -> TestResult {
    let addresses = hosts_of("10.16.44", 100);
    let silent = silent_server().await?;
    for first in [silent.address, closed_port()?] {
        let second = naming_server().await?;
        let pass = pass(&addresses, &config(&[first, second.address])).await;
        assert!(pass.has_named(&addresses), "{:?}", pass.reasons());
        assert!(pass.outcome.is_reverse_dns_available);
        // Every host is asked for once, those that showed the way too.
        assert_eq!(times_asked(&second), each_asked(&addresses, 1));
    }
    // And no longer of the server that has been silent.
    assert_eq!(times_asked(&silent), each_asked(&addresses[..64], 1));
    Ok(())
}

#[tokio::test]
async fn a_zone_without_answers_costs_the_other_hosts_no_name() -> TestResult {
    let zone = hosts_of("10.16.40", 70);
    let healthy = hosts_of("10.16.41", 100);
    let addresses = [zone.clone(), healthy.clone()].concat();
    for (code, reason) in [
        (None, "timeout"),
        (Some(SERVER_FAILURE), "server-failure"),
        (Some(REFUSED), "refused"),
    ] {
        let only = server(move |address, _| match address.starts_with("10.16.40.") {
            true => code.map_or(Says::Nothing, Says::Code),
            false => Says::Name(name_of(address)),
        })
        .await?;
        let pass = pass(&addresses, &config(&[only.address])).await;
        assert!(pass.has_named(&healthy), "{reason}: {:?}", pass.reasons());
        assert_eq!(pass.reasons(), BTreeMap::from([(reason, 70)]));
        assert!(pass.outcome.is_reverse_dns_available, "{reason}");
        assert!(!pass.outcome.is_time_budget_exhausted, "{reason}");
        // Two lookups for a host that gets no answer, one for the others.
        let expected = [each_asked(&zone, 2), each_asked(&healthy, 1)];
        let expected = expected.into_iter().flatten().collect();
        assert_eq!(times_asked(&only), expected, "{reason}");
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_lost_for_every_host_costs_none_its_name() -> TestResult {
    let addresses = hosts_of("10.16.45", 100);
    let lossy = server(|address, times| match times {
        1 => Says::Nothing,
        _ => Says::Name(name_of(address)),
    })
    .await?;
    let pass = pass(&addresses, &config(&[lossy.address])).await;
    assert!(pass.has_named(&addresses), "{:?}", pass.reasons());
    assert!(pass.outcome.is_reverse_dns_available);
    assert_eq!(times_asked(&lossy), each_asked(&addresses, 2));
    Ok(())
}

/// That a private address has no name counts from no public server, also not from one that named
/// hosts of a public network.
#[tokio::test]
async fn a_public_server_does_not_speak_for_private_hosts() -> TestResult {
    let public_hosts = hosts_of("198.51.100", 64);
    let private_hosts = hosts_of("10.16.50", 36);
    let (silent, public) = (silent_server().await?, public_server().await?);
    let addresses = [public_hosts.clone(), private_hosts.clone()].concat();
    let pass = pass(&addresses, &config(&[silent.address, public.address])).await;
    assert!(pass.has_named(&public_hosts), "{:?}", pass.reasons());
    assert_eq!(pass.reasons(), BTreeMap::from([("timeout", 36)]));
    assert!(pass.outcome.is_reverse_dns_available);
    // Both were asked for each private host, both times.
    for server in [&silent, &public] {
        let times = times_asked(server);
        assert!(private_hosts.iter().all(|ip| times.get(ip) == Some(&2)));
    }
    Ok(())
}

#[tokio::test]
async fn a_few_hosts_keep_the_failure_of_the_first_server() -> TestResult {
    let addresses = hosts_of("10.16.42", 12);
    let failing = server(|_, _| Says::Code(SERVER_FAILURE)).await?;
    let silent = silent_server().await?;
    for (first, reason) in [
        (failing.address, "server-failure"),
        (silent.address, "timeout"),
        (closed_port()?, "unreachable"),
    ] {
        let publics = [public_server().await?, public_server().await?];
        let servers = [first, publics[0].address, publics[1].address];
        let pass = pass(&addresses, &config(&servers)).await;
        assert_eq!(pass.reasons(), BTreeMap::from([(reason, 12)]));
        for public in &publics {
            assert_eq!(times_asked(public), each_asked(&addresses, 1), "{reason}");
        }
    }
    Ok(())
}

/// The three addresses that are asked of every server before the pass gives up.
#[tokio::test]
async fn a_pass_that_no_server_helps_ends_soon_and_blames_dns() -> TestResult {
    let mut thousand = Vec::new();
    for network in ["10.16.40", "10.16.41", "10.16.42", "10.16.43"] {
        thousand.extend(hosts_of(network, 250));
    }
    let silent = silent_server().await?;
    for (first, reason) in [(silent.address, "timeout"), (closed_port()?, "unreachable")] {
        let public = public_server().await?;
        let started = Instant::now();
        let pass = pass(&thousand, &config(&[first, public.address])).await;
        // Its whole time would be a minute.
        assert!(started.elapsed() < Duration::from_secs(20), "{reason}");
        let expected = BTreeMap::from([(reason, 66), ("skipped-no-resolver", 934)]);
        assert_eq!(pass.reasons(), expected);
        assert!(!pass.outcome.is_reverse_dns_available, "{reason}");
        assert!(!pass.outcome.is_time_budget_exhausted, "{reason}");
        let asked = [0, 64, 999].map(|index| thousand[index].clone());
        assert_eq!(times_asked(&public), each_asked(&asked, 1), "{reason}");
        // What was found for these three stands with them.
        for ip in &asked {
            assert_eq!(pass.statuses[ip], reason, "{ip}");
        }
    }
    Ok(())
}

/// A server that says nothing to the first 64 lookups, and then `says(address)`.
async fn server_that_wakes_up(
    says: impl Fn(&str) -> Says + Send + Sync + 'static,
) -> std::io::Result<FakeDns> {
    let lookups = AtomicUsize::new(0);
    server(
        move |address, _| match lookups.fetch_add(1, Ordering::SeqCst) {
            0..64 => Says::Nothing,
            _ => says(address),
        },
    )
    .await
}

#[tokio::test]
async fn an_error_from_the_server_does_not_keep_the_pass_going() -> TestResult {
    let addresses = hosts_of("10.16.44", 100);
    for (code, reason) in [(SERVER_FAILURE, "server-failure"), (REFUSED, "refused")] {
        let only = server_that_wakes_up(move |_| Says::Code(code)).await?;
        let pass = pass(&addresses, &config(&[only.address])).await;
        let expected = [(reason, 3), ("timeout", 63), ("skipped-no-resolver", 34)];
        assert_eq!(pass.reasons(), BTreeMap::from(expected));
        for index in [0, 64, 99] {
            assert_eq!(pass.statuses[&addresses[index]], reason);
        }
        assert!(!pass.outcome.is_reverse_dns_available, "{reason}");
    }
    Ok(())
}

#[tokio::test]
async fn no_host_is_looked_up_more_than_twice() -> TestResult {
    let addresses = hosts_of("10.16.44", 100);
    let first = addresses[0].clone();
    let only = server_that_wakes_up(move |address| match address == first {
        true => Says::Name(name_of(address)),
        false => Says::Code(SERVER_FAILURE),
    })
    .await?;
    let pass = pass(&addresses, &config(&[only.address])).await;
    assert!(pass.has_named(&addresses[..1]));
    assert_eq!(pass.reasons(), BTreeMap::from([("server-failure", 99)]));
    assert_eq!(times_asked(&only), each_asked(&addresses, 2));
    Ok(())
}

#[tokio::test]
async fn hosts_named_by_the_hosts_file_are_never_asked_for() -> TestResult {
    let addresses = hosts_of("10.16.44", 100);
    let mut file = tempfile::NamedTempFile::new()?;
    let listed = [64, 99].map(|index| addresses[index].clone());
    for ip in &listed {
        std::io::Write::write_all(&mut file, format!("{ip} {}\n", name_of(ip)).as_bytes())?;
    }
    let with_file = |servers: &[SocketAddr]| ReverseDnsConfig {
        hosts_file_override: Some(file.path().to_path_buf()),
        ..config(servers)
    };
    // A host that was found twice is one address.
    let found = [
        addresses.clone(),
        vec![addresses[0].clone(), addresses[65].clone()],
    ]
    .concat();
    let not_listed: Vec<String> = addresses
        .iter()
        .filter(|ip| !listed.contains(ip))
        .cloned()
        .collect();

    let silent = silent_server().await?;
    let alone = pass(&found, &with_file(&[silent.address])).await;
    assert!(alone.has_named(&listed));
    let expected = BTreeMap::from([("timeout", 66), ("skipped-no-resolver", 32)]);
    assert_eq!(alone.reasons(), expected);
    let mut asked = each_asked(&not_listed[..64], 1);
    asked.insert(not_listed[0].clone(), 2);
    asked.extend(each_asked(
        &[not_listed[64].clone(), not_listed[97].clone()],
        1,
    ));
    assert_eq!(times_asked(&silent), asked);

    let naming = naming_server().await?;
    let helped = pass(&found, &with_file(&[silent.address, naming.address])).await;
    assert!(helped.has_named(&addresses), "{:?}", helped.reasons());
    assert_eq!(times_asked(&naming), each_asked(&not_listed, 1));
    Ok(())
}

/// The time runs out while the other servers are asked: what they said is kept.
#[tokio::test(flavor = "multi_thread")]
async fn the_time_limit_holds_for_the_way_past_a_silent_server_too() -> TestResult {
    let addresses = hosts_of("10.16.44", 100);
    let is_first = AtomicBool::new(true);
    let slow = server(move |address, _| {
        if is_first.swap(false, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1_800));
        }
        Says::Name(name_of(address))
    })
    .await?;
    let silent = silent_server().await?;
    let config = ReverseDnsConfig {
        total_budget_override_ms: Some(2_000),
        retry_timeout_ms: 10_000,
        ..config(&[silent.address, slow.address])
    };
    let pass = pass(&addresses, &config).await;
    assert!(pass.outcome.is_time_budget_exhausted);
    assert!(pass.has_named(&[0, 64, 99].map(|index| addresses[index].clone())));
    let expected = BTreeMap::from([("timeout", 63), ("skipped-time-budget", 34)]);
    assert_eq!(pass.reasons(), expected);
    Ok(())
}

/// A server that names one public host says nothing of the private ones, which the first server
/// names when it is asked again.
#[tokio::test]
async fn a_second_try_asks_the_first_server_first() -> TestResult {
    let addresses = [vec!["198.51.100.7".to_string()], hosts_of("10.0.0", 39)].concat();
    let first = server(
        |address, times| match address.starts_with("10.") && times > 1 {
            true => Says::Name(name_of(address)),
            false => Says::Nothing,
        },
    )
    .await?;
    let public = public_server().await?;
    let pass = pass(&addresses, &config(&[first.address, public.address])).await;
    assert!(pass.has_named(&addresses), "{:?}", pass.reasons());
    Ok(())
}
