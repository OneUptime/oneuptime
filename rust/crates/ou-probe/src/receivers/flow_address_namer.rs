//! Names for the addresses in a probe's flows (`FlowAddressNamer.ts`, #5340).
//!
//! The Traffic pages show an address by name where the project knows one. The project's
//! inventory and the names people give addresses are the server's to read; DNS is this
//! probe's, because only a resolver inside the network knows its private addresses. So the
//! probe that received the flows looks their addresses up, on the resolver its host is set to
//! use (or the ones `PROBE_FLOW_NAME_DNS_SERVERS` names), and sends the names it found with
//! the flows (`addressNames`). The server keeps each name on the flow rows, so a name read
//! later is the name the address had then.
//!
//! What it asks, and what it never does:
//!
//! - Only the busiest addresses: each forward's addresses wait by the bytes they carried, and
//!   the most first are looked up, at most `PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE` a minute and
//!   8 at a time. Nothing a flow carries can make it ask more.
//! - Never an address that names no machine (loopback, link-local, multicast, broadcast,
//!   unspecified).
//! - On a global probe of a hosted instance (`BILLING_ENABLED`, shared by every sign-up),
//!   never a private address either: there the resolver is the one OneUptime's own network
//!   uses, and it would answer for addresses that are not the sender's. Public addresses'
//!   names are public, and are looked up there too.
//! - A PTR answer is kept only when it is forward-confirmed: the name's own A or AAAA records
//!   hold the address. A stale record, or one that claims another's name, names nothing. A
//!   name in the probe host's hosts file is the operator's own, and kept as it is.
//! - Answers are kept: a name for an hour, "no name" for 30 minutes, a lookup that failed for
//!   5 minutes; at most 20,000 addresses are remembered. A known name keeps being sent while
//!   it is looked up again, and a lookup that fails keeps the name it had.
//! - The lookups never hold up a forward: a forward carries the names already known, and an
//!   address looked up meanwhile is named from the next one on.

use crate::discovery::{hosts_file_names, normalize_reverse_dns_name};
use crate::monitors::dns_domain::{query_dns_wire, system_dns_servers, DecodedDnsMessage};
use crate::wire::NetworkFlowRecord;
use ou_runtime::faults;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// `PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE` when it is not set.
pub(crate) const DEFAULT_LOOKUPS_PER_MINUTE: u32 = 300;
/// The most it may be set to.
pub(crate) const MAX_LOOKUPS_PER_MINUTE: u32 = 6000;
/// The most servers `PROBE_FLOW_NAME_DNS_SERVERS` keeps.
const MAX_DNS_SERVERS: usize = 3;

const LOOKUP_CONCURRENCY: usize = 8;
const NAME_KEPT_FOR: Duration = Duration::from_secs(60 * 60);
const NO_NAME_KEPT_FOR: Duration = Duration::from_secs(30 * 60);
const FAILURE_KEPT_FOR: Duration = Duration::from_secs(5 * 60);
const MAX_KEPT_ANSWERS: usize = 20_000;
/// Addresses waiting for a lookup, at most: the busiest are kept.
const MAX_WAITING: usize = 5_000;
/// The names of a PTR answer tried for a forward confirmation, at most.
const MAX_NAMES_CONFIRMED_PER_ADDRESS: usize = 3;
/// How long one DNS question may take (`DEFAULT_REVERSE_DNS_TIMEOUT_IN_MS`).
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);

const A: u16 = 1;
const PTR: u16 = 12;
const AAAA: u16 = 28;

/// What the probe is set to look up, and whom to ask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowNameSettings {
    /// Whether it looks any address up (`PROBE_FLOW_NAME_LOOKUP_ENABLED`).
    pub is_enabled: bool,
    /// Whether it looks private addresses up too: everywhere but on a hosted instance's
    /// global probes.
    pub looks_up_private_addresses: bool,
    /// The most lookups it starts a minute (`PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE`); 0 is none.
    pub lookups_per_minute: u32,
    /// The DNS servers it asks (`PROBE_FLOW_NAME_DNS_SERVERS`); none is the host's own.
    pub servers: Vec<SocketAddr>,
}

impl FlowNameSettings {
    /// What the collector says of them as it starts, if it looks anything up.
    pub(crate) fn describe(&self) -> Option<String> {
        if !self.is_enabled || self.lookups_per_minute == 0 {
            return None;
        }
        let whose = if self.servers.is_empty() {
            "this host's resolver".to_string()
        } else {
            let servers: Vec<String> = self.servers.iter().map(ToString::to_string).collect();
            servers.join(", ")
        };
        Some(format!(
            "Flow collector looks up DNS names for the busiest {}addresses it forwards (at most \
             {} a minute, on {whose}); set PROBE_FLOW_NAME_LOOKUP_ENABLED=false to turn this off.",
            if self.looks_up_private_addresses {
                ""
            } else {
                "public "
            },
            self.lookups_per_minute,
        ))
    }
}

/// `PROBE_FLOW_NAME_DNS_SERVERS`, read: IP addresses separated by commas, each with a port when
/// it is not 53 (`10.0.0.53`, `10.0.0.53:5353`, `fd00::53`, `[fd00::53]:5353`), and the entries
/// that are none. A host name is left out: a resolver cannot be found by name before there is
/// one.
pub(crate) fn parse_dns_servers(value: &str) -> (Vec<SocketAddr>, Vec<String>) {
    let (mut servers, mut invalid) = (Vec::new(), Vec::new());
    for entry in value.split(',').map(str::trim).filter(|it| !it.is_empty()) {
        let server = entry
            .parse::<IpAddr>()
            .map(|address| SocketAddr::new(address, 53))
            .or_else(|_| entry.parse::<SocketAddrV4>().map(SocketAddr::V4))
            .or_else(|_| entry.parse::<SocketAddrV6>().map(SocketAddr::V6))
            .ok()
            .filter(|server| server.port() != 0);
        match server {
            None => invalid.push(entry.to_string()),
            Some(server) if !servers.contains(&server) && servers.len() < MAX_DNS_SERVERS => {
                servers.push(server);
            }
            Some(_) => {}
        }
    }
    (servers, invalid)
}

/// Where an address is used (`SecurityAddressScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Reachable from the internet.
    Public,
    /// A private network's.
    Private,
    /// Every machine has it, or none does: it names no machine.
    Local,
}

fn scope_of(address: IpAddr) -> Scope {
    match address {
        IpAddr::V4(address) => match address.octets() {
            [0 | 127 | 224..=255, ..] | [169, 254, ..] => Scope::Local,
            [10, ..] | [172, 16..=31, ..] | [192, 168, ..] | [100, 64..=127, ..] => Scope::Private,
            _ => Scope::Public,
        },
        IpAddr::V6(address) => {
            let [first, ..] = address.segments();
            if address.is_unspecified()
                || address.is_loopback()
                || first & 0xffc0 == 0xfe80
                || first & 0xff00 == 0xff00
            {
                Scope::Local
            } else if first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfec0 {
                Scope::Private
            } else {
                Scope::Public
            }
        }
    }
}

/// An address as it is looked up and kept, whatever its spelling: an IPv4 address an IPv6 one
/// maps is that IPv4 address.
fn canonical(address: &str) -> Option<IpAddr> {
    let address: IpAddr = address.trim().parse().ok()?;
    Some(address.to_canonical())
}

/// The name a PTR question about an address is asked under.
fn reverse_name(address: IpAddr) -> String {
    let mut name = String::new();
    match address {
        IpAddr::V4(address) => {
            for octet in address.octets().iter().rev() {
                let _ = write!(name, "{octet}.");
            }
            name.push_str("in-addr.arpa");
        }
        IpAddr::V6(address) => {
            for octet in address.octets().iter().rev() {
                let _ = write!(name, "{:x}.{:x}.", octet & 0x0f, octet >> 4);
            }
            name.push_str("ip6.arpa");
        }
    }
    name
}

/// What a lookup came to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lookup {
    /// The address's name, confirmed.
    Named(String),
    /// It has none.
    NoName,
    /// It could not be done: ask again sooner.
    Failed,
}

/// What is known of an address.
#[derive(Debug, Clone)]
struct Known {
    name: Option<String>,
    expires_at: Instant,
    /// Where it stands among the answers kept, oldest first.
    age: u64,
}

#[derive(Debug, Default)]
struct State {
    known: HashMap<IpAddr, Known>,
    by_age: BTreeMap<u64, IpAddr>,
    answers: u64,
    /// The addresses waiting for a lookup, by the bytes they carried.
    waiting: HashMap<IpAddr, u64>,
    in_flight: HashSet<IpAddr>,
    lookups_this_minute: u32,
    minute_started_at: Option<Instant>,
}

impl State {
    fn note(
        &mut self,
        address: IpAddr,
        octets: u64,
        looks_up_private_addresses: bool,
        now: Instant,
    ) {
        let is_answered = |known: &Known| known.expires_at > now;
        if self.in_flight.contains(&address) || self.known.get(&address).is_some_and(is_answered) {
            return;
        }
        if let Some(waiting) = self.waiting.get_mut(&address) {
            *waiting = waiting.saturating_add(octets);
            return;
        }
        let is_nameable = match scope_of(address) {
            Scope::Public => true,
            Scope::Private => looks_up_private_addresses,
            Scope::Local => false,
        };
        if !is_nameable {
            return;
        }
        // Full: the least busy tenth makes room.
        if self.waiting.len() >= MAX_WAITING {
            self.keep_the_busiest_waiting(MAX_WAITING / 10 * 9);
        }
        self.waiting.insert(address, octets);
    }

    /// The addresses waiting, busiest first.
    fn waiting_by_traffic(&self) -> Vec<(IpAddr, u64)> {
        let mut waiting: Vec<(IpAddr, u64)> = self
            .waiting
            .iter()
            .map(|(address, octets)| (*address, *octets))
            .collect();
        waiting.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        waiting
    }

    fn keep_the_busiest_waiting(&mut self, count: usize) {
        let mut waiting = self.waiting_by_traffic();
        waiting.truncate(count);
        self.waiting = waiting.into_iter().collect();
    }

    /// Takes one of the minute's lookups, if any is left.
    fn take_lookup(&mut self, lookups_per_minute: u32, now: Instant) -> bool {
        let is_new_minute = self
            .minute_started_at
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(60));
        if is_new_minute {
            self.minute_started_at = Some(now);
            self.lookups_this_minute = 0;
        }
        if self.lookups_this_minute >= lookups_per_minute {
            return false;
        }
        self.lookups_this_minute += 1;
        true
    }

    /// The busiest addresses waiting, now being looked up: as many as may be at once, while
    /// the minute's allowance lasts.
    fn start_lookups(&mut self, lookups_per_minute: u32, now: Instant) -> Vec<IpAddr> {
        let mut started = Vec::new();
        for (address, _) in self.waiting_by_traffic() {
            if self.in_flight.len() >= LOOKUP_CONCURRENCY
                || !self.take_lookup(lookups_per_minute, now)
            {
                break;
            }
            self.waiting.remove(&address);
            self.in_flight.insert(address);
            started.push(address);
        }
        started
    }

    /// Keeps what a lookup of `address` came to. One that failed leaves the name the address
    /// had, while the resolver is away.
    fn answer(&mut self, address: IpAddr, lookup: Lookup, now: Instant) {
        self.in_flight.remove(&address);
        let before = self.known.remove(&address);
        if let Some(before) = &before {
            self.by_age.remove(&before.age);
        }
        let (name, kept_for) = match lookup {
            Lookup::Named(name) => (Some(name), NAME_KEPT_FOR),
            Lookup::NoName => (None, NO_NAME_KEPT_FOR),
            Lookup::Failed => (before.and_then(|known| known.name), FAILURE_KEPT_FOR),
        };
        self.answers += 1;
        self.by_age.insert(self.answers, address);
        self.known.insert(
            address,
            Known {
                name,
                expires_at: now + kept_for,
                age: self.answers,
            },
        );
        while self.known.len() > MAX_KEPT_ANSWERS {
            let Some((_, oldest)) = self.by_age.pop_first() else {
                break;
            };
            self.known.remove(&oldest);
        }
    }
}

/// Looks up the names of the addresses a probe's flows carry, for every port it receives flows
/// on.
#[derive(Debug)]
pub struct FlowAddressNamer {
    settings: FlowNameSettings,
    hosts_file: PathBuf,
    resolv_conf: PathBuf,
    lookup_timeout: Duration,
    state: Mutex<State>,
    /// How far tests have moved its clock on.
    #[cfg(test)]
    skipped: Mutex<Duration>,
}

impl FlowAddressNamer {
    /// One that asks as `settings` say, reading the host's own hosts file and resolver.
    pub fn new(settings: FlowNameSettings) -> Arc<Self> {
        Arc::new(Self::reading(
            settings,
            Path::new("/etc/hosts"),
            Path::new("/etc/resolv.conf"),
        ))
    }

    fn reading(settings: FlowNameSettings, hosts_file: &Path, resolv_conf: &Path) -> Self {
        Self {
            settings,
            hosts_file: hosts_file.to_path_buf(),
            resolv_conf: resolv_conf.to_path_buf(),
            lookup_timeout: LOOKUP_TIMEOUT,
            state: Mutex::new(State::default()),
            #[cfg(test)]
            skipped: Mutex::new(Duration::ZERO),
        }
    }

    fn is_enabled(&self) -> bool {
        self.settings.is_enabled && self.settings.lookups_per_minute > 0
    }

    #[cfg(not(test))]
    fn now(&self) -> Instant {
        Instant::now()
    }

    #[cfg(test)]
    fn now(&self) -> Instant {
        Instant::now() + *self.skipped.lock()
    }

    /// The canonical form of each address of `records`, as they write it, with the bytes its
    /// record carried.
    fn addresses_of(
        records: &[NetworkFlowRecord],
    ) -> impl Iterator<Item = (&str, IpAddr, u64)> + '_ {
        records
            .iter()
            .flat_map(|record| {
                [&record.source_ip_address, &record.destination_ip_address]
                    .map(|address| (address.as_str(), record.octets))
            })
            .filter_map(|(written, octets)| Some((written, canonical(written)?, octets)))
    }

    /// Has a forward's addresses wait for a lookup, each by the bytes it carried, when no
    /// answer for it is known or its answer is due again.
    pub(crate) fn note(&self, records: &[NetworkFlowRecord]) {
        if !self.is_enabled() {
            return;
        }
        let now = self.now();
        let mut state = self.state.lock();
        for (_, address, octets) in Self::addresses_of(records) {
            state.note(
                address,
                octets,
                self.settings.looks_up_private_addresses,
                now,
            );
        }
    }

    /// The names known for a forward's addresses, each address as the records write it. An
    /// address whose answer is due again keeps its name until the new answer says otherwise.
    pub(crate) fn names_for(&self, records: &[NetworkFlowRecord]) -> BTreeMap<String, String> {
        if !self.is_enabled() {
            return BTreeMap::new();
        }
        let state = self.state.lock();
        Self::addresses_of(records)
            .filter_map(|(written, address, _)| {
                let name = state.known.get(&address)?.name.clone()?;
                Some((written.to_string(), name))
            })
            .collect()
    }

    /// Starts lookups for the busiest addresses waiting, while the limits let it. The collector
    /// does not wait for them.
    pub(crate) fn pump(self: &Arc<Self>) -> Vec<JoinHandle<()>> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let started = self
            .state
            .lock()
            .start_lookups(self.settings.lookups_per_minute, self.now());
        started
            .into_iter()
            .map(|address| {
                let namer = Arc::clone(self);
                tokio::spawn(async move {
                    let resolved = faults::caught(namer.resolve(address)).await;
                    let lookup = resolved.unwrap_or(Lookup::Failed);
                    let now = namer.now();
                    namer.state.lock().answer(address, lookup, now);
                })
            })
            .collect()
    }

    /// The address's name, now: the hosts file's, else a PTR name whose own A or AAAA records
    /// point back to it, the first of a few.
    async fn resolve(&self, address: IpAddr) -> Lookup {
        if let Some(name) = hosts_file_names(&self.hosts_file).remove(&address) {
            return Lookup::Named(name);
        }
        let servers = if self.settings.servers.is_empty() {
            system_dns_servers(&self.resolv_conf).await
        } else {
            self.settings.servers.clone()
        };
        let Some(answer) = self.ask(&servers, &reverse_name(address), PTR).await else {
            return Lookup::Failed;
        };
        let mut names: Vec<String> = Vec::new();
        for record in answer.answers.iter().filter(|record| record.rtype == PTR) {
            if let Some(name) = normalize_reverse_dns_name(&record.display_value) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names.truncate(MAX_NAMES_CONFIRMED_PER_ADDRESS);
        let family = if address.is_ipv4() { A } else { AAAA };
        let mut has_failed = false;
        for name in names {
            match self.ask(&servers, &name, family).await {
                Some(answer) => {
                    let points_back = answer.answers.iter().any(|record| {
                        record.rtype == family && canonical(&record.display_value) == Some(address)
                    });
                    if points_back {
                        return Lookup::Named(name);
                    }
                }
                None => has_failed = true,
            }
        }
        // A name that could not be confirmed is no name.
        if has_failed {
            Lookup::Failed
        } else {
            Lookup::NoName
        }
    }

    /// Asks `servers` in turn, all of them within one timeout: the first answer, be it that
    /// there is no such record. `None` when none of them could say.
    async fn ask(
        &self,
        servers: &[SocketAddr],
        name: &str,
        record_type: u16,
    ) -> Option<DecodedDnsMessage> {
        let deadline = Instant::now() + self.lookup_timeout;
        for server in servers {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let answer = query_dns_wire(*server, name, record_type, false, false, left).await;
            // NOERROR, and NXDOMAIN.
            if let Ok(answer) = answer {
                if matches!(answer.rcode, 0 | 3) {
                    return Some(answer);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{dns_name, dns_question, dns_reply, FakeDns};
    use chrono::Utc;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    /// How a DNS server of the tests answers one question.
    #[derive(Debug, Clone)]
    enum Says {
        /// With these names (PTR) or addresses (A, AAAA).
        Records(&'static [&'static str]),
        /// With a response code and no record.
        Code(u16),
        /// Never.
        Nothing,
    }

    const SERVFAIL: u16 = 2;

    type Zone = Arc<Mutex<HashMap<(String, u16), Says>>>;

    /// A network: a DNS server on 127.0.0.1 that answers from a zone, and a namer that asks
    /// it. What the zone does not hold does not exist.
    struct Network {
        zone: Zone,
        dns: FakeDns,
        namer: Arc<FlowAddressNamer>,
        _dir: tempfile::TempDir,
    }

    impl Network {
        async fn start() -> TestResult<Self> {
            Self::start_with(|_| {}).await
        }

        async fn start_with(set: impl FnOnce(&mut FlowNameSettings)) -> TestResult<Self> {
            let zone = Zone::default();
            let answers = Arc::clone(&zone);
            let dns = FakeDns::start_replying(move |query| answer(&answers, query)).await?;
            let mut settings = FlowNameSettings {
                is_enabled: true,
                looks_up_private_addresses: true,
                lookups_per_minute: DEFAULT_LOOKUPS_PER_MINUTE,
                servers: vec![dns.address],
            };
            set(&mut settings);
            let dir = tempfile::tempdir()?;
            let hosts = dir.path().join("hosts");
            std::fs::write(
                &hosts,
                "127.0.0.1 localhost\n10.0.0.77 printer-lobby # ours\n",
            )?;
            // The host's own resolver, which asks the same server.
            let resolv_conf = dir.path().join("resolv.conf");
            std::fs::write(&resolv_conf, format!("nameserver {}\n", dns.address))?;
            let mut namer = FlowAddressNamer::reading(settings, &hosts, &resolv_conf);
            namer.lookup_timeout = Duration::from_millis(300);
            Ok(Self {
                zone,
                dns,
                namer: Arc::new(namer),
                _dir: dir,
            })
        }

        fn say(&self, name: &str, record_type: u16, says: Says) {
            self.zone
                .lock()
                .insert((name.to_string(), record_type), says);
        }

        /// The address's PTR record is `name`, whose own record is the address.
        fn name_address(&self, address: &'static str, name: &'static str) -> TestResult {
            let canonical = canonical(address).ok_or("not an address")?;
            let family = if canonical.is_ipv4() { A } else { AAAA };
            self.say(
                &reverse_name(canonical),
                PTR,
                Says::Records(Box::leak(Box::new([name]))),
            );
            self.say(name, family, Says::Records(Box::leak(Box::new([address]))));
            Ok(())
        }

        /// What was asked, as `name type`, in order.
        fn asked(&self) -> Vec<String> {
            self.dns
                .queries()
                .iter()
                .map(|query| format!("{} {}", dns_question(query), question_type(query)))
                .collect()
        }

        /// The addresses whose PTR record was asked for.
        fn looked_up(&self) -> usize {
            let is_ptr = |asked: &String| asked.ends_with(" 12");
            self.asked().iter().filter(|asked| is_ptr(asked)).count()
        }

        async fn pump(&self) -> TestResult {
            for lookup in self.namer.pump() {
                lookup.await?;
            }
            Ok(())
        }

        async fn look_up(&self, address: &str) -> TestResult<Lookup> {
            Ok(self
                .namer
                .resolve(canonical(address).ok_or("not an address")?)
                .await)
        }

        fn waiting(&self) -> usize {
            self.namer.state.lock().waiting.len()
        }

        fn skip(&self, by: Duration) {
            *self.namer.skipped.lock() += by;
        }
    }

    fn question_type(query: &[u8]) -> u16 {
        let end = 12 + dns_name(&dns_question(query)).len();
        u16::from_be_bytes([query[end], query[end + 1]])
    }

    fn answer(zone: &Zone, query: &[u8]) -> Vec<Vec<u8>> {
        let (name, record_type) = (dns_question(query), question_type(query));
        let says = zone.lock().get(&(name, record_type)).cloned();
        match says {
            // NXDOMAIN.
            None => vec![dns_reply(query, 3, &[])],
            Some(Says::Nothing) => Vec::new(),
            Some(Says::Code(code)) => vec![dns_reply(query, code, &[])],
            Some(Says::Records(records)) => {
                let records: Vec<(Option<&str>, u16, u32, Vec<u8>)> = records
                    .iter()
                    .map(|record| {
                        let data = match record.parse::<IpAddr>() {
                            Ok(IpAddr::V4(address)) => address.octets().to_vec(),
                            Ok(IpAddr::V6(address)) => address.octets().to_vec(),
                            Err(_) => dns_name(record),
                        };
                        (None, record_type, 60, data)
                    })
                    .collect();
                vec![dns_reply(query, 0, &records)]
            }
        }
    }

    fn record(source: &str, destination: &str, octets: u64) -> NetworkFlowRecord {
        NetworkFlowRecord {
            exporter_ip_address: "10.255.0.1".to_string(),
            source_ip_address: source.to_string(),
            destination_ip_address: destination.to_string(),
            source_port: 0,
            destination_port: 443,
            protocol_number: 6,
            octets,
            packets: 1,
            flow_start_at: Utc::now(),
            flow_end_at: Utc::now(),
            input_interface_index: None,
            output_interface_index: None,
            tcp_flags: None,
            tos: None,
            flow_format: None,
            sampling_rate: None,
            flow_count: None,
        }
    }

    fn named(name: &str) -> Lookup {
        Lookup::Named(name.to_string())
    }

    // -- A name only when it points back -------------------------------------------------------

    #[tokio::test]
    async fn a_ptr_name_is_the_address_s_only_when_it_points_back() -> TestResult {
        let network = Network::start().await?;
        network.say(
            "35.167.18.10.in-addr.arpa",
            PTR,
            Says::Records(&["fs01.corp.example"]),
        );
        network.say(
            "fs01.corp.example",
            A,
            Says::Records(&["10.18.167.36", "10.18.167.35"]),
        );
        assert_eq!(
            network.look_up("10.18.167.35").await?,
            named("fs01.corp.example")
        );
        assert_eq!(
            network.asked(),
            ["35.167.18.10.in-addr.arpa 12", "fs01.corp.example 1"]
        );

        // A record that is stale, or claims another's name: its own address is another.
        network.say(
            "9.113.0.203.in-addr.arpa",
            PTR,
            Says::Records(&["payroll.example.com"]),
        );
        network.say("payroll.example.com", A, Says::Records(&["198.51.100.1"]));
        assert_eq!(network.look_up("203.0.113.9").await?, Lookup::NoName);

        // An IPv6 address is confirmed by AAAA records.
        network.name_address("2001:db8::5", "v6.corp.example")?;
        assert_eq!(
            network.look_up("2001:DB8:0::5").await?,
            named("v6.corp.example")
        );
        assert_eq!(
            network.asked().get(4).map(String::as_str),
            Some("5.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.ip6.arpa 12")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_few_of_an_address_s_names_are_tried() -> TestResult {
        let network = Network::start().await?;
        network.say(
            "5.0.0.10.in-addr.arpa",
            PTR,
            Says::Records(&[
                "old.corp.example",
                "older.corp.example",
                "current.corp.example",
                "never-tried.corp.example",
            ]),
        );
        network.say("current.corp.example", A, Says::Records(&["10.0.0.5"]));
        network.say("never-tried.corp.example", A, Says::Records(&["10.0.0.5"]));
        assert_eq!(
            network.look_up("10.0.0.5").await?,
            named("current.corp.example")
        );
        assert_eq!(network.asked().len(), 1 + MAX_NAMES_CONFIRMED_PER_ADDRESS);

        // What is no DNS name is none of them.
        network.say(
            "6.0.0.10.in-addr.arpa",
            PTR,
            Says::Records(&["<img src=x>", "has spaces", "6.0.0.10.in-addr.arpa"]),
        );
        assert_eq!(network.look_up("10.0.0.6").await?, Lookup::NoName);
        assert_eq!(network.asked().len(), 2 + MAX_NAMES_CONFIRMED_PER_ADDRESS);
        Ok(())
    }

    /// The hosts file's name is the operator's own: kept as it is, without asking DNS.
    #[tokio::test]
    async fn the_hosts_file_names_an_address_without_dns() -> TestResult {
        let network = Network::start().await?;
        assert_eq!(network.look_up("10.0.0.77").await?, named("printer-lobby"));
        assert!(network.asked().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_resolver_that_fails_or_does_not_answer_is_asked_again_sooner() -> TestResult {
        let network = Network::start().await?;
        // No record is an answer.
        assert_eq!(network.look_up("10.0.0.4").await?, Lookup::NoName);
        network.say("5.0.0.10.in-addr.arpa", PTR, Says::Nothing);
        assert_eq!(network.look_up("10.0.0.5").await?, Lookup::Failed);
        network.say("6.0.0.10.in-addr.arpa", PTR, Says::Code(SERVFAIL));
        assert_eq!(network.look_up("10.0.0.6").await?, Lookup::Failed);
        // Its name could not be confirmed, because that lookup failed.
        network.name_address("10.0.0.7", "seven.corp.example")?;
        network.say("seven.corp.example", A, Says::Code(SERVFAIL));
        assert_eq!(network.look_up("10.0.0.7").await?, Lookup::Failed);
        Ok(())
    }

    /// Without `PROBE_FLOW_NAME_DNS_SERVERS`, the host's own resolver is asked; with it, the
    /// servers it names, the next when one cannot answer.
    #[tokio::test]
    async fn the_servers_set_are_asked_instead_of_the_host_s() -> TestResult {
        let network = Network::start_with(|settings| settings.servers.clear()).await?;
        network.name_address("10.0.0.5", "five.corp.example")?;
        assert_eq!(
            network.look_up("10.0.0.5").await?,
            named("five.corp.example")
        );

        let refusing =
            FakeDns::start_replying(|query| vec![dns_reply(query, SERVFAIL, &[])]).await?;
        let network =
            Network::start_with(|settings| settings.servers.insert(0, refusing.address)).await?;
        network.name_address("10.0.0.5", "five.corp.example")?;
        assert_eq!(
            network.look_up("10.0.0.5").await?,
            named("five.corp.example")
        );
        assert_eq!(refusing.queries().len(), 2);
        Ok(())
    }

    // -- What is asked, and how often ----------------------------------------------------------

    #[tokio::test]
    async fn an_address_that_names_no_machine_is_never_asked_about() -> TestResult {
        let network = Network::start().await?;
        network.namer.note(&[
            record("127.0.0.1", "0.0.0.0", 1),
            record("169.254.10.1", "224.0.0.251", 1),
            record("255.255.255.255", "::1", 1),
            record("::", "fe80::1", 1),
            record("ff02::1", "not-an-address", 1),
            record("", "::ffff:127.0.0.1", 1),
        ]);
        assert_eq!(network.waiting(), 0);
        network.pump().await?;
        assert!(network.asked().is_empty());
        Ok(())
    }

    /// The resolver of a hosted instance's shared probe is OneUptime's own, and is asked about
    /// public addresses only.
    #[tokio::test]
    async fn a_shared_probe_asks_about_public_addresses_only() -> TestResult {
        let network =
            Network::start_with(|settings| settings.looks_up_private_addresses = false).await?;
        let private = [
            "10.0.0.5",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "fd00::5",
        ];
        for address in private {
            network.namer.note(&[record(address, "198.51.100.20", 1)]);
        }
        assert_eq!(network.waiting(), 1);
        network.name_address("198.51.100.20", "www.example.com")?;
        network.pump().await?;
        assert_eq!(network.looked_up(), 1);
        assert_eq!(
            network
                .namer
                .names_for(&[record("10.0.0.5", "198.51.100.20", 1)]),
            BTreeMap::from([("198.51.100.20".to_string(), "www.example.com".to_string())])
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_busiest_addresses_are_asked_first_and_never_more_than_a_minute_allows(
    ) -> TestResult {
        let network = Network::start_with(|settings| settings.lookups_per_minute = 2).await?;
        network.namer.note(&[
            record("10.0.0.1", "10.0.0.2", 10),
            record("10.0.0.3", "10.0.0.4", 5000),
            record("10.0.0.1", "10.0.0.5", 9000),
        ]);
        assert_eq!(network.waiting(), 5);
        network.pump().await?;
        // 10.0.0.1 carried 9,010 bytes, 10.0.0.5 9,000: the two asked.
        let mut asked = network.asked();
        asked.sort();
        assert_eq!(
            asked,
            ["1.0.0.10.in-addr.arpa 12", "5.0.0.10.in-addr.arpa 12"]
        );
        assert_eq!(network.waiting(), 3);

        network.skip(Duration::from_secs(59));
        network.pump().await?;
        assert_eq!(network.looked_up(), 2);
        network.skip(Duration::from_secs(1));
        network.pump().await?;
        assert_eq!(network.looked_up(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn eight_addresses_are_looked_up_at_once() -> TestResult {
        let network = Network::start().await?;
        for last in 1..=20u8 {
            let address = format!("10.0.0.{last}");
            network.say(&reverse_name(address.parse()?), PTR, Says::Nothing);
            network.namer.note(&[record(&address, &address, 1)]);
        }
        let first = network.namer.pump();
        assert_eq!(first.len(), LOOKUP_CONCURRENCY);
        // While those wait for an answer, no more is asked; nor do they wait for another.
        assert!(network.namer.pump().is_empty());
        assert_eq!(network.waiting(), 12);
        network.namer.note(&[record("10.0.0.1", "10.0.0.2", 1)]);
        assert_eq!(network.waiting(), 12);
        for lookup in first {
            lookup.await?;
        }
        assert_eq!(network.namer.pump().len(), LOOKUP_CONCURRENCY);
        Ok(())
    }

    #[tokio::test]
    async fn the_addresses_waiting_are_bounded_and_the_busiest_stay() -> TestResult {
        let network = Network::start().await?;
        let address = |index: usize| format!("10.1.{}.{}", index / 256, index % 256);
        for index in 0..MAX_WAITING + 10 {
            let address = address(index);
            network
                .namer
                .note(&[record(&address, "127.0.0.1", index as u64)]);
        }
        assert_eq!(network.waiting(), MAX_WAITING / 10 * 9 + 10);
        let state = network.namer.state.lock();
        let is_waiting = |index: usize| {
            canonical(&address(index)).is_some_and(|address| state.waiting.contains_key(&address))
        };
        assert!(!is_waiting(0) && is_waiting(MAX_WAITING - 1) && is_waiting(MAX_WAITING + 9));
        Ok(())
    }

    #[tokio::test]
    async fn lookups_turned_off_ask_nothing_and_send_nothing() -> TestResult {
        for set in [
            (|settings: &mut FlowNameSettings| settings.is_enabled = false) as fn(&mut _),
            |settings| settings.lookups_per_minute = 0,
        ] {
            let network = Network::start_with(set).await?;
            let records = [record("10.0.0.77", "10.0.0.2", 1)];
            network.namer.note(&records);
            network.pump().await?;
            assert_eq!(network.waiting(), 0);
            assert!(network.namer.names_for(&records).is_empty());
            assert_eq!(network.namer.settings.describe(), None);
        }
        Ok(())
    }

    // -- What is kept --------------------------------------------------------------------------

    #[tokio::test]
    async fn a_name_is_sent_once_known_as_the_records_write_the_address() -> TestResult {
        let network = Network::start().await?;
        network.name_address("2001:db8::5", "v6.corp.example")?;
        let records = [record("2001:DB8::5", "10.0.0.9", 1)];
        network.namer.note(&records);
        // Not looked up yet: nothing to send.
        assert!(network.namer.names_for(&records).is_empty());
        network.pump().await?;
        assert_eq!(
            network.namer.names_for(&records),
            BTreeMap::from([("2001:DB8::5".to_string(), "v6.corp.example".to_string())])
        );
        Ok(())
    }

    #[tokio::test]
    async fn answers_are_kept_each_for_its_own_time() -> TestResult {
        let network = Network::start().await?;
        network.name_address("10.0.0.1", "one.corp.example")?;
        network.say("3.0.0.10.in-addr.arpa", PTR, Says::Code(SERVFAIL));
        let records = [
            record("10.0.0.1", "10.0.0.2", 1),
            record("10.0.0.3", "10.0.0.3", 1),
        ];
        let due = |network: &Network| {
            network.namer.note(&records);
            let mut due: Vec<String> = network
                .namer
                .state
                .lock()
                .waiting
                .drain()
                .map(|(address, _)| address.to_string())
                .collect();
            due.sort();
            due
        };
        network.namer.note(&records);
        network.pump().await?;
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
        // A failed lookup for 5 minutes, "no name" for 30, a name for an hour.
        network.skip(minutes(4));
        assert!(due(&network).is_empty());
        network.skip(minutes(1));
        assert_eq!(due(&network), ["10.0.0.3"]);
        network.skip(minutes(24));
        assert_eq!(due(&network), ["10.0.0.3"]);
        network.skip(minutes(1));
        assert_eq!(due(&network), ["10.0.0.2", "10.0.0.3"]);
        network.skip(minutes(30));
        assert_eq!(due(&network), ["10.0.0.1", "10.0.0.2", "10.0.0.3"]);
        Ok(())
    }

    /// A known name keeps being sent while it is due again, and while the resolver is away.
    #[tokio::test]
    async fn a_name_is_sent_until_a_new_answer_says_otherwise() -> TestResult {
        let network = Network::start().await?;
        network.name_address("10.0.0.5", "five.corp.example")?;
        let records = [record("10.0.0.5", "10.0.0.5", 1)];
        let names = |name: &str| BTreeMap::from([("10.0.0.5".to_string(), name.to_string())]);
        network.namer.note(&records);
        network.pump().await?;
        assert_eq!(
            network.namer.names_for(&records),
            names("five.corp.example")
        );

        network.skip(NAME_KEPT_FOR);
        network.say("5.0.0.10.in-addr.arpa", PTR, Says::Code(SERVFAIL));
        network.namer.note(&records);
        assert_eq!(
            network.namer.names_for(&records),
            names("five.corp.example")
        );
        network.pump().await?;
        assert_eq!(
            network.namer.names_for(&records),
            names("five.corp.example")
        );

        network.skip(FAILURE_KEPT_FOR);
        network.name_address("10.0.0.5", "renamed.corp.example")?;
        network.namer.note(&records);
        network.pump().await?;
        assert_eq!(
            network.namer.names_for(&records),
            names("renamed.corp.example")
        );
        Ok(())
    }

    #[test]
    fn the_answers_kept_are_bounded_and_the_oldest_goes_first() -> TestResult {
        let mut state = State::default();
        let now = Instant::now();
        let address = |index: usize| IpAddr::from([10, 1, (index / 256) as u8, index as u8]);
        for index in 0..MAX_KEPT_ANSWERS {
            state.answer(address(index), Lookup::NoName, now);
        }
        // Answered again, the first is the newest.
        state.answer(address(0), Lookup::NoName, now);
        state.answer(address(MAX_KEPT_ANSWERS), Lookup::NoName, now);
        assert_eq!(state.known.len(), MAX_KEPT_ANSWERS);
        assert_eq!(state.by_age.len(), MAX_KEPT_ANSWERS);
        assert!(state.known.contains_key(&address(0)));
        assert!(!state.known.contains_key(&address(1)));
        Ok(())
    }

    // -- Its settings --------------------------------------------------------------------------

    #[test]
    fn dns_servers_are_ip_addresses_with_a_port_when_it_is_not_53() {
        let servers = |text: &str| {
            let (servers, invalid) = parse_dns_servers(text);
            let servers: Vec<String> = servers.iter().map(ToString::to_string).collect();
            (servers, invalid)
        };
        // A fourth is past the limit, not invalid; one named twice is asked once.
        assert_eq!(
            servers(" 10.0.0.53, 10.0.0.54:5353 ,10.0.0.53,fd00::53, [fd00::54]:5353 "),
            (
                vec![
                    "10.0.0.53:53".to_string(),
                    "10.0.0.54:5353".to_string(),
                    "[fd00::53]:53".to_string()
                ],
                vec![]
            )
        );
        let not_servers = [
            "dns.corp.example",
            "10.0.0.53:0",
            "10.0.0.53:99999",
            "[fd00::53]",
            "10.0.0.53:abc",
            "10.0.0.256",
        ];
        assert_eq!(
            servers(&not_servers.join(", ")),
            (vec![], not_servers.map(str::to_string).to_vec())
        );
        assert_eq!(servers(" , "), (vec![], vec![]));
    }

    #[test]
    fn the_collector_says_whose_names_it_looks_up_and_where() {
        let mut settings = FlowNameSettings {
            is_enabled: true,
            looks_up_private_addresses: true,
            lookups_per_minute: 300,
            servers: Vec::new(),
        };
        assert_eq!(
            settings.describe().as_deref(),
            Some("Flow collector looks up DNS names for the busiest addresses it forwards (at most 300 a minute, on this host's resolver); set PROBE_FLOW_NAME_LOOKUP_ENABLED=false to turn this off.")
        );
        settings.looks_up_private_addresses = false;
        settings.servers = parse_dns_servers("10.0.0.53,10.0.0.54:5353").0;
        assert_eq!(
            settings.describe().as_deref(),
            Some("Flow collector looks up DNS names for the busiest public addresses it forwards (at most 300 a minute, on 10.0.0.53:53, 10.0.0.54:5353); set PROBE_FLOW_NAME_LOOKUP_ENABLED=false to turn this off.")
        );
    }
}
