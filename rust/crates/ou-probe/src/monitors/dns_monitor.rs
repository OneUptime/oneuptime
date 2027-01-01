//! The DNS monitor (`DnsMonitor.ts`): asks for one type of record of one name the way the TS
//! probe's resolver (Node's `dns.promises.Resolver`, that is c-ares) asks for it, retries as
//! the TS probe does, and reports the records, the failure and the attempts in its words.

use crate::monitors::dns_domain::{
    decode_dns_response, encode_dns_query, query_dns_wire, DecodedDnsMessage, DecodedDnsRr,
};
use crate::monitors::network::wildcard_bind_addr;
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::step_limits::{can_retry, probe_timeout_failure_cause, RETRY_PAUSE};
use crate::unreadable::{self, Unreadable};
use crate::wire::{DnsMonitorResponse, DnsRecordResponse, DnsRecordType, ProbeAttempt};
use chrono::Utc;
use rand::Rng;
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::Instant;

/// How long c-ares waits for a server's answer in its first round at least, and at most,
/// whatever the step's timeout.
const FIRST_ROUND_WAIT_MIN: Duration = Duration::from_millis(250);
const FIRST_ROUND_WAIT_MAX: Duration = Duration::from_secs(5);

/// How often c-ares asks each server within one attempt (Node's default `tries`).
const TRIES_PER_SERVER: usize = 4;

/// The retries of a step whose DNS config holds no usable count (`DEFAULT_RETRIES_WHEN_UNSET`).
pub(crate) const DEFAULT_DNS_RETRIES: u32 = 2;

/// Whom the DNSSEC check asks when the step names no DNS server: Google Public DNS, which
/// validates, as the TS probe's `dig +dnssec` does.
pub(crate) const DNSSEC_FALLBACK_SERVER: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 53);

/// The criteria filter that reads whether the answer is DNSSEC-validated (`CheckOn`).
const DNSSEC_IS_VALID: &str = "DNSSEC Is Valid";

/// The longest name the TS probe hands to dig (`isValidHostnameOrIP`).
const MAX_DIG_NAME_LENGTH: usize = 253;

/// What a DNS step asks for: `name`'s records of `record_type`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DnsQuestion<'a> {
    pub(crate) name: &'a str,
    pub(crate) record_type: DnsRecordType,
}

/// How a DNS step asks: whom (each in turn), waiting how long, trying how often, for which
/// monitor, whom it asks whether this probe is online when no attempt succeeds, and whom it
/// asks whether the answer is DNSSEC-validated (no one when its criteria do not read that).
#[derive(Debug, Clone, Copy)]
pub(crate) struct DnsCheck<'a> {
    pub(crate) servers: &'a [SocketAddr],
    pub(crate) timeout: Duration,
    pub(crate) retries: u32,
    pub(crate) monitor_id: &'a str,
    pub(crate) online_check: &'a OnlineCheck,
    pub(crate) dnssec_server: Option<SocketAddr>,
}

/// Why an attempt got no records.
struct DnsFailure {
    cause: String,
    /// Whether no server answered in time. The cause quotes the name, which may hold any word.
    is_timeout: bool,
}

impl From<Unreadable> for DnsFailure {
    fn from(unreadable: Unreadable) -> Self {
        Self {
            cause: unreadable.to_string(),
            is_timeout: false,
        }
    }
}

/// Asks as the TS probe's `DnsMonitorUtil.query` does. `None` when no attempt got the records
/// and this probe cannot reach the reference sites either: the check says nothing.
pub(crate) async fn query_dns(
    question: DnsQuestion<'_>,
    check: DnsCheck<'_>,
) -> Option<DnsMonitorResponse> {
    let DnsQuestion { name, record_type } = question;
    let monitor_id = check.monitor_id;
    let mut attempts = Vec::new();
    let mut attempt_number = 1u32;
    loop {
        let message =
            format!("DNS Query: {monitor_id} {name} {record_type:?} - Retry: {attempt_number}");
        tracing::debug!("{message}");
        let attempted_at = Utc::now();
        let started = Instant::now();
        let answer = unreadable::attempt("The DNS server", async {
            let answer = resolve(question, check.servers, check.timeout).await;
            answer.map_err(|error| DnsFailure {
                cause: error.message(question),
                is_timeout: error == AresError::Timeout,
            })
        })
        .await;
        let response_time_in_ms = whole_ms(started.elapsed());
        let failure = match answer {
            Ok(records) => {
                let is_dnssec_valid = match check.dnssec_server {
                    Some(server) => {
                        unreadable::part(is_authenticated(server, question, check.timeout))
                            .await
                            .flatten()
                    }
                    None => None,
                };
                attempts.push(ProbeAttempt {
                    attempt_number,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(response_time_in_ms),
                    response_code: None,
                    is_online: true,
                    failure_cause: None,
                });
                return Some(DnsMonitorResponse {
                    is_online: true,
                    response_time_in_ms,
                    failure_cause: String::new(),
                    records,
                    is_dnssec_valid,
                    is_timeout: None,
                    total_attempts: Some(count(&attempts)),
                    probe_attempts: Some(attempts),
                });
            }
            Err(failure) => failure,
        };
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(response_time_in_ms),
            response_code: None,
            is_online: false,
            failure_cause: Some(failure.cause.clone()),
        });
        if can_retry(attempt_number, check.retries) {
            attempt_number += 1;
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        if !check.online_check.can_probe_website_monitors().await {
            let message = format!("DnsMonitor - Probe is not online. Cannot query {monitor_id} {name} - ERROR: Error: {}", failure.cause);
            tracing::error!("{message}");
            return None;
        }
        let DnsFailure { cause, is_timeout } = failure;
        let failure_cause = if is_timeout {
            probe_timeout_failure_cause(attempt_number)
        } else {
            cause
        };
        return Some(DnsMonitorResponse {
            is_online: false,
            response_time_in_ms,
            failure_cause,
            records: Vec::new(),
            is_dnssec_valid: None,
            is_timeout: Some(is_timeout),
            total_attempts: Some(count(&attempts)),
            probe_attempts: Some(attempts),
        });
    }
}

/// `elapsed` in whole milliseconds, rounded up.
fn whole_ms(elapsed: Duration) -> f64 {
    f64::from(u32::try_from(elapsed.as_nanos().div_ceil(1_000_000)).unwrap_or(u32::MAX))
}

fn count(attempts: &[ProbeAttempt]) -> u32 {
    u32::try_from(attempts.len()).unwrap_or(u32::MAX)
}

/// Why a query got no records: c-ares's status, as Node names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AresError {
    NoData,
    FormErr,
    ServFail,
    NotFound,
    NotImp,
    Refused,
    BadName,
    BadResp,
    ConnRefused,
    Timeout,
}

impl AresError {
    fn code(self) -> &'static str {
        match self {
            Self::NoData => "ENODATA",
            Self::FormErr => "EFORMERR",
            Self::ServFail => "ESERVFAIL",
            Self::NotFound => "ENOTFOUND",
            Self::NotImp => "ENOTIMP",
            Self::Refused => "EREFUSED",
            Self::BadName => "EBADNAME",
            Self::BadResp => "EBADRESP",
            Self::ConnRefused => "ECONNREFUSED",
            Self::Timeout => "ETIMEOUT",
        }
    }

    /// The message Node's `resolve*` rejects with, as `queryA ENOTFOUND example.com`, and what it
    /// means when the name is there without a record of the type.
    fn message(self, question: DnsQuestion<'_>) -> String {
        let DnsQuestion { name, record_type } = question;
        let syscall = match record_type {
            DnsRecordType::A => "queryA",
            DnsRecordType::AAAA => "queryAaaa",
            DnsRecordType::CNAME => "queryCname",
            DnsRecordType::MX => "queryMx",
            DnsRecordType::NS => "queryNs",
            DnsRecordType::TXT => "queryTxt",
            DnsRecordType::SOA => "querySoa",
            DnsRecordType::PTR => "queryPtr",
            DnsRecordType::SRV => "querySrv",
            DnsRecordType::CAA => "queryCaa",
        };
        let message = format!("{syscall} {} {name}", self.code());
        match self {
            Self::NoData => format!("{message}: the name has no {record_type:?} record"),
            _ => message,
        }
    }

    /// The status c-ares gives an answer's response code, if it is an error
    /// (`ares_dns_query_reply_tostatus`).
    fn of_rcode(rcode: u8) -> Option<Self> {
        match rcode {
            1 => Some(Self::FormErr),
            2 => Some(Self::ServFail),
            3 => Some(Self::NotFound),
            4 => Some(Self::NotImp),
            5 => Some(Self::Refused),
            _ => None,
        }
    }
}

/// Asks `servers` as c-ares does for one call of Node's `resolve*`: each server in turn, four
/// rounds, waiting twice as long each round. A server that does not answer, or whose port
/// refuses, hands over to the next; the first answer is final, whatever its response code.
async fn resolve(
    question: DnsQuestion<'_>,
    servers: &[SocketAddr],
    timeout: Duration,
) -> Result<Vec<DnsRecordResponse>, AresError> {
    let id: u16 = rand::thread_rng().gen();
    let query = encode_dns_query(
        id,
        question.name,
        question.record_type.wire_code(),
        false,
        false,
    )
    .map_err(|_| AresError::BadName)?;
    let first_round_wait = timeout.clamp(FIRST_ROUND_WAIT_MIN, FIRST_ROUND_WAIT_MAX);
    let tries = servers.len() * TRIES_PER_SERVER;
    let mut last_error = AresError::Timeout;
    for (try_index, server) in servers.iter().cycle().take(tries).enumerate() {
        let wait = round_wait(first_round_wait, try_index / servers.len());
        match ask(*server, &query, id, wait).await {
            Ok(message) => return records_in(&message, question),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

/// How long c-ares waits for an answer in round `round` (0 the first): twice as long as in
/// the round before, cut by up to half at random so that probes do not retry in step, and
/// never shorter than the first round.
fn round_wait(first: Duration, round: usize) -> Duration {
    let doublings = u32::try_from(round).unwrap_or(u32::MAX);
    let doubled = first.saturating_mul(2u32.saturating_pow(doublings));
    let cut: f64 = rand::thread_rng().gen_range(0.0..=0.5);
    doubled.mul_f64(1.0 - cut).max(first)
}

/// One try: `query` sent to `server` over UDP, and over TCP when the answer is truncated,
/// waiting up to `wait`. Datagrams that do not carry the query's ID are skipped.
async fn ask(
    server: SocketAddr,
    query: &[u8],
    id: u16,
    wait: Duration,
) -> Result<DecodedDnsMessage, AresError> {
    let exchange = async {
        let socket = UdpSocket::bind(wildcard_bind_addr(server)).await?;
        socket.connect(server).await?;
        socket.send(query).await?;
        let mut datagram = vec![0u8; usize::from(u16::MAX)];
        loop {
            let length = socket.recv(&mut datagram).await?;
            datagram.truncate(length);
            if datagram.starts_with(&id.to_be_bytes()) {
                return Ok(datagram);
            }
            datagram.resize(usize::from(u16::MAX), 0);
        }
    };
    let answer = settled(tokio::time::timeout(wait, exchange).await)?;
    let message = decoded(&answer)?;
    if message.truncated {
        return ask_over_tcp(server, query, wait).await;
    }
    Ok(message)
}

/// The try again over TCP, as c-ares makes it for a truncated answer.
async fn ask_over_tcp(
    server: SocketAddr,
    query: &[u8],
    wait: Duration,
) -> Result<DecodedDnsMessage, AresError> {
    let exchange = async {
        let mut stream = TcpStream::connect(server).await?;
        let length = u16::try_from(query.len()).unwrap_or(u16::MAX);
        stream
            .write_all(&[&length.to_be_bytes()[..], query].concat())
            .await?;
        let mut answer = vec![0u8; usize::from(stream.read_u16().await?)];
        stream.read_exact(&mut answer).await?;
        Ok(answer)
    };
    decoded(&settled(tokio::time::timeout(wait, exchange).await)?)
}

/// A try's outcome: out of time is ETIMEOUT, a socket error (as when nothing listens on the
/// server's port) ECONNREFUSED.
fn settled(
    outcome: Result<std::io::Result<Vec<u8>>, tokio::time::error::Elapsed>,
) -> Result<Vec<u8>, AresError> {
    match outcome {
        Err(_) => Err(AresError::Timeout),
        Ok(Err(_)) => Err(AresError::ConnRefused),
        Ok(Ok(answer)) => Ok(answer),
    }
}

fn decoded(answer: &[u8]) -> Result<DecodedDnsMessage, AresError> {
    decode_dns_response(answer).map_err(|_| AresError::BadResp)
}

/// The records of the type asked for that `message` holds, written as Node's `resolve*` writes
/// them, or c-ares's error for it. Where it holds none the name has no data, also when it is an
/// alias of a name without such a record.
fn records_in(
    message: &DecodedDnsMessage,
    question: DnsQuestion<'_>,
) -> Result<Vec<DnsRecordResponse>, AresError> {
    if let Some(error) = AresError::of_rcode(message.rcode) {
        return Err(error);
    }
    let asked = question.record_type;
    let record = |answer: &DecodedDnsRr, ttl: Option<u32>| DnsRecordResponse {
        record_type: asked,
        value: answer.display_value.clone(),
        ttl,
    };
    let mut answers = message
        .answers
        .iter()
        .filter(|answer| answer.rtype == asked.wire_code());
    let records: Vec<_> = match asked {
        DnsRecordType::A | DnsRecordType::AAAA => answers
            .map(|answer| record(answer, Some(answer.ttl)))
            .collect(),
        // The first alias of a chain is the name's own.
        DnsRecordType::CNAME => answers.take(1).map(|alias| record(alias, None)).collect(),
        // The SOA's TTL is its minimum, the zone's negative-caching time.
        DnsRecordType::SOA => {
            let soa = answers.next().map(|soa| {
                let minimum = soa.display_value.rsplit(' ').next();
                record(soa, minimum.and_then(|minimum| minimum.parse().ok()))
            });
            soa.into_iter().collect()
        }
        _ => answers.map(|answer| record(answer, None)).collect(),
    };
    if records.is_empty() {
        return Err(AresError::NoData);
    }
    Ok(records)
}

/// Whether `server` says the answer is DNSSEC-validated (`checkDnssec`, `dig +dnssec`'s AD
/// flag): asked once, with the DO and AD bits, within the step's timeout. `None` when it does
/// not answer.
async fn is_authenticated(
    server: SocketAddr,
    question: DnsQuestion<'_>,
    timeout: Duration,
) -> Option<bool> {
    let qtype = question.record_type.wire_code();
    query_dns_wire(server, question.name, qtype, true, false, timeout)
        .await
        .ok()
        .map(|message| message.ad_flag)
}

/// Whom a DNS step asks whether its answer is DNSSEC-validated (`needsDnssecCheck`,
/// `checkDnssec`): the step's server, written as `server_name` and found at `server`, else
/// `fallback`. No one when the step does not ask for it, or when the TS probe would refuse
/// to hand its names to dig.
pub(crate) fn dnssec_server(
    step: &Value,
    question: DnsQuestion<'_>,
    server: Option<(&str, SocketAddr)>,
    fallback: SocketAddr,
) -> Option<SocketAddr> {
    let named_for_dig = is_hostname_or_ip(question.name)
        && server.is_none_or(|(server_name, _)| is_hostname_or_ip(server_name));
    (needs_dnssec_check(step) && named_for_dig)
        .then(|| server.map_or(fallback, |(_, address)| address))
}

/// Whether a step asks whether its answer is DNSSEC-validated: as its `checkDnssec` says,
/// else when one of its criteria's filters reads it.
fn needs_dnssec_check(step: &Value) -> bool {
    step.get("checkDnssec")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            step.pointer("/monitorCriteria/value/monitorCriteriaInstanceArray")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|criteria| criteria.pointer("/value/filters").and_then(Value::as_array))
                .flatten()
                .any(|filter| {
                    filter.get("checkOn").and_then(Value::as_str) == Some(DNSSEC_IS_VALID)
                })
        })
}

/// Whether the TS probe hands `value` to dig (`isValidHostnameOrIP`): at most 253
/// characters, and an IPv4 address, an IPv6 address as its simplified pattern reads one, or
/// letters, digits, hyphens and dots that start and end with a letter or a digit.
fn is_hostname_or_ip(value: &str) -> bool {
    let alphanumeric = |c: char| c.is_ascii_alphanumeric();
    let hostname = value.starts_with(alphanumeric)
        && value.ends_with(alphanumeric)
        && value
            .chars()
            .all(|c| alphanumeric(c) || c == '-' || c == '.');
    (1..=MAX_DIG_NAME_LENGTH).contains(&value.len()) && (hostname || is_simple_ipv6(value))
}

/// The TS probe's simplified IPv6 pattern: eight groups of one to four hex digits, `::`, or
/// groups around one `::` that end with a group (so `::1` is not one, and `fe80::1` is).
fn is_simple_ipv6(value: &str) -> bool {
    let group =
        |text: &str| (1..=4).contains(&text.len()) && text.chars().all(|c| c.is_ascii_hexdigit());
    // `(group:)*`: nothing, or groups each followed by a colon.
    let groups_then_colons = |text: &str| {
        text.is_empty()
            || text
                .strip_suffix(':')
                .is_some_and(|groups| groups.split(':').all(group))
    };
    let full = value.split(':').count() == 8 && value.split(':').all(group);
    let compressed = value.char_indices().any(|(at, c)| {
        c == ':' && groups_then_colons(&value[..at]) && value[at + 1..].split(':').all(group)
    });
    full || value == "::" || compressed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{dns_name, dns_reply, FakeDns, DNS_FLAG_AD, DNS_FLAG_TC};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const A: u16 = 1;
    const NS: u16 = 2;
    const CNAME: u16 = 5;
    const SOA: u16 = 6;
    const PTR: u16 = 12;
    const MX: u16 = 15;
    const TXT: u16 = 16;
    const AAAA: u16 = 28;
    const SRV: u16 = 33;
    const CAA: u16 = 257;

    fn question(name: &str, record_type: DnsRecordType) -> DnsQuestion<'_> {
        DnsQuestion { name, record_type }
    }

    /// A check of `servers` that waits a quarter second, does not retry and asks a
    /// self-hosted probe's online check (always online).
    fn check<'a>(servers: &'a [SocketAddr], online_check: &'a OnlineCheck) -> DnsCheck<'a> {
        DnsCheck {
            servers,
            timeout: Duration::from_millis(250),
            retries: 0,
            monitor_id: "mon-1",
            online_check,
            dnssec_server: None,
        }
    }

    fn self_hosted() -> OnlineCheck {
        OnlineCheck::new(false, true, ou_http_kit::SsrfPolicy::default())
    }

    /// What a server that knows these names answers, the way the fake in the TS probe's
    /// tests does (`dnsq/fake.js`): the records of each name whatever the type asked.
    fn zone(query: &[u8]) -> Option<Vec<u8>> {
        let ip = |octets: [u8; 4]| octets.to_vec();
        let u16s = |values: &[u16]| {
            values
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect::<Vec<_>>()
        };
        let caa = |flags: u8, tag: &str, value: &str| {
            [
                &[flags, tag.len() as u8][..],
                tag.as_bytes(),
                value.as_bytes(),
            ]
            .concat()
        };
        let text = |parts: &[&str]| {
            parts
                .iter()
                .flat_map(|part| [&[part.len() as u8][..], part.as_bytes()].concat())
                .collect::<Vec<_>>()
        };
        let reply = |answers: &[(Option<&str>, u16, u32, Vec<u8>)]| dns_reply(query, 0, answers);
        Some(match crate::test_support::dns_question(query).as_str() {
            "a.test" => reply(&[
                (None, A, 60, ip([10, 0, 0, 1])),
                (None, A, 30, ip([10, 0, 0, 2])),
            ]),
            "nodata.test" => reply(&[]),
            // A name of 401 bytes, and none has more than 255.
            "endless.test" => reply(&[(Some(&["a"; 200].join(".")), A, 60, ip([10, 0, 0, 1]))]),
            "onlyalias.test" => reply(&[(None, CNAME, 60, dns_name("target.test"))]),
            "chain.test" => reply(&[
                (None, CNAME, 60, dns_name("target.test")),
                (Some("target.test"), A, 60, ip([10, 0, 0, 7])),
            ]),
            "alias.test" => reply(&[
                (
                    None,
                    AAAA,
                    60,
                    [&[0x20, 1, 0xd, 0xb8][..], &[0; 11], &[2]].concat(),
                ),
                (None, CNAME, 60, dns_name("x.test")),
                (Some("x.test"), CNAME, 60, dns_name("y.test")),
            ]),
            "v6.test" => reply(&[(
                None,
                AAAA,
                60,
                [&[0x20, 1, 0xd, 0xb8][..], &[0; 11], &[1]].concat(),
            )]),
            "mx.test" => reply(&[(
                None,
                MX,
                60,
                [&u16s(&[10])[..], &dns_name("mail.test")].concat(),
            )]),
            "ns.test" => reply(&[(None, NS, 60, dns_name("ns1.test"))]),
            "txt.test" => reply(&[
                (None, TXT, 60, text(&["hello ", "world"])),
                (None, TXT, 60, text(&["second"])),
            ]),
            "soa.test" => reply(&[(
                None,
                SOA,
                99,
                [
                    dns_name("ns.test"),
                    dns_name("host.test"),
                    [1u32, 2, 3, 4, 5]
                        .iter()
                        .flat_map(|v| v.to_be_bytes())
                        .collect(),
                ]
                .concat(),
            )]),
            "ptr.test" => reply(&[(None, PTR, 60, dns_name("target.test"))]),
            "srv.test" => reply(&[(
                None,
                SRV,
                60,
                [&u16s(&[1, 2, 3])[..], &dns_name("target.test")].concat(),
            )]),
            "caa.test" => reply(&[
                (None, CAA, 60, caa(0, "issue", "letsencrypt.org")),
                (None, CAA, 60, caa(128, "iodef", "mailto:a@b.test")),
                (None, CAA, 60, caa(0, "contactemail", "x@y.test")),
                (None, CAA, 60, caa(0, "issuewild", ";")),
            ]),
            "formerr.test" => dns_reply(query, 1, &[]),
            "servfail.test" => dns_reply(query, 2, &[]),
            "nx.test" | "timeout.nx.test" => dns_reply(query, 3, &[]),
            "notimp.test" => dns_reply(query, 4, &[]),
            "refused.test" => dns_reply(query, 5, &[]),
            "yxdomain.test" => dns_reply(query, 6, &[(None, A, 60, ip([10, 0, 0, 6]))]),
            "malformed.test" => query[..12].to_vec(),
            "validated.test" => dns_reply(query, DNS_FLAG_AD, &[(None, A, 60, ip([10, 0, 0, 3]))]),
            _ => return None,
        })
    }

    fn records(answer: &Result<Vec<DnsRecordResponse>, AresError>) -> Vec<(String, Option<u32>)> {
        answer
            .iter()
            .flatten()
            .map(|record| (record.value.clone(), record.ttl))
            .collect()
    }

    fn values(pairs: &[(&str, Option<u32>)]) -> Vec<(String, Option<u32>)> {
        pairs
            .iter()
            .map(|(value, ttl)| ((*value).to_string(), *ttl))
            .collect()
    }

    #[tokio::test]
    async fn records_are_what_node_resolves() -> TestResult {
        let server = FakeDns::start(zone).await?;
        let servers = [server.address];
        let wait = Duration::from_secs(5);
        let ask =
            |name: &'static str, record_type| resolve(question(name, record_type), &servers, wait);
        use DnsRecordType as T;
        assert_eq!(
            records(&ask("a.test", T::A).await),
            values(&[("10.0.0.1", Some(60)), ("10.0.0.2", Some(30))])
        );
        // An alias chain: only the addresses.
        assert_eq!(
            records(&ask("chain.test", T::A).await),
            values(&[("10.0.0.7", Some(60))])
        );
        // An alias without an address of the type asked.
        assert_eq!(ask("alias.test", T::A).await, Err(AresError::NoData));
        assert_eq!(
            records(&ask("alias.test", T::AAAA).await),
            values(&[("2001:db8::2", Some(60))])
        );
        // Addresses of the other family only.
        assert_eq!(ask("v6.test", T::A).await, Err(AresError::NoData));
        assert_eq!(ask("a.test", T::AAAA).await, Err(AresError::NoData));
        // A CNAME question: the first alias.
        assert_eq!(
            records(&ask("chain.test", T::CNAME).await),
            values(&[("target.test", None)])
        );
        assert_eq!(
            records(&ask("alias.test", T::CNAME).await),
            values(&[("x.test", None)])
        );
        assert_eq!(ask("a.test", T::CNAME).await, Err(AresError::NoData));
        assert_eq!(
            records(&ask("mx.test", T::MX).await),
            values(&[("10 mail.test", None)])
        );
        assert_eq!(
            records(&ask("ns.test", T::NS).await),
            values(&[("ns1.test", None)])
        );
        assert_eq!(
            records(&ask("txt.test", T::TXT).await),
            values(&[("hello world", None), ("second", None)])
        );
        assert_eq!(
            records(&ask("soa.test", T::SOA).await),
            values(&[("ns.test host.test 1 2 3 4 5", Some(5))])
        );
        assert_eq!(
            records(&ask("ptr.test", T::PTR).await),
            values(&[("target.test", None)])
        );
        assert_eq!(
            records(&ask("srv.test", T::SRV).await),
            values(&[("1 2 3 target.test", None)])
        );
        assert_eq!(
            records(&ask("caa.test", T::CAA).await),
            values(&[
                ("0 letsencrypt.org", None),
                ("128 mailto:a@b.test", None),
                ("0", None),
                ("0 ;", None)
            ])
        );
        // Answers of other types, an alias among them.
        for record_type in [T::MX, T::NS, T::TXT, T::SOA, T::PTR, T::SRV, T::CAA] {
            for name in ["a.test", "onlyalias.test"] {
                let answer = ask(name, record_type).await;
                assert_eq!(answer, Err(AresError::NoData), "{record_type:?} {name}");
            }
        }
        // A response code c-ares does not know is read for its answers.
        assert_eq!(
            records(&ask("yxdomain.test", T::A).await),
            values(&[("10.0.0.6", Some(60))])
        );
        Ok(())
    }

    #[tokio::test]
    async fn failures_are_worded_as_node_words_them() -> TestResult {
        let server = FakeDns::start(zone).await?;
        let servers = [server.address];
        let wait = Duration::from_secs(5);
        let failure = |name: &'static str, record_type| async move {
            let question = question(name, record_type);
            resolve(question, &servers, wait)
                .await
                .err()
                .map(|error| error.message(question))
        };
        use DnsRecordType as T;
        for (name, words) in [
            (
                "nodata.test",
                "queryA ENODATA nodata.test: the name has no A record",
            ),
            ("formerr.test", "queryA EFORMERR formerr.test"),
            ("servfail.test", "queryA ESERVFAIL servfail.test"),
            ("nx.test", "queryA ENOTFOUND nx.test"),
            ("notimp.test", "queryA ENOTIMP notimp.test"),
            ("refused.test", "queryA EREFUSED refused.test"),
            ("bad..name", "queryA EBADNAME bad..name"),
        ] {
            assert_eq!(failure(name, T::A).await.as_deref(), Some(words));
        }
        for (record_type, words) in [
            (T::AAAA, "queryAaaa ENOTFOUND nx.test"),
            (T::CNAME, "queryCname ENOTFOUND nx.test"),
            (T::MX, "queryMx ENOTFOUND nx.test"),
            (T::NS, "queryNs ENOTFOUND nx.test"),
            (T::TXT, "queryTxt ENOTFOUND nx.test"),
            (T::SOA, "querySoa ENOTFOUND nx.test"),
            (T::PTR, "queryPtr ENOTFOUND nx.test"),
            (T::SRV, "querySrv ENOTFOUND nx.test"),
            (T::CAA, "queryCaa ENOTFOUND nx.test"),
        ] {
            assert_eq!(
                failure("nx.test", record_type).await.as_deref(),
                Some(words)
            );
        }
        // A name the query cannot carry is not sent.
        assert_eq!(server.queries().len(), 15);
        Ok(())
    }

    #[tokio::test]
    async fn an_error_answer_is_final_and_a_silent_or_closed_server_hands_over() -> TestResult {
        let failing = FakeDns::start(|query| Some(dns_reply(query, 2, &[]))).await?;
        let silent = FakeDns::start(|_| None).await?;
        let closed = ou_runtime::testing::address_of_its_own()?;
        let answering = FakeDns::start(zone).await?;
        let wait = Duration::from_millis(250);
        let a = question("a.test", DnsRecordType::A);

        // SERVFAIL is the answer: the next server is not asked.
        let answer = resolve(a, &[failing.address, answering.address], wait).await;
        assert_eq!(answer, Err(AresError::ServFail));
        assert!(answering.queries().is_empty());

        let started = Instant::now();
        let answer = resolve(a, &[silent.address, closed, answering.address], wait).await;
        assert_eq!(records(&answer).len(), 2);
        assert!(
            started.elapsed() >= wait,
            "the silent server is given its quarter second"
        );
        assert_eq!((silent.queries().len(), answering.queries().len()), (1, 1));

        let answer = resolve(a, &[closed], wait).await;
        assert_eq!(
            answer.map_err(|error| error.message(a)),
            Err("queryA ECONNREFUSED a.test".to_string())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_silent_server_is_asked_four_times_waiting_longer_each_time() -> TestResult {
        let silent = FakeDns::start(|_| None).await?;
        let started = Instant::now();
        // A wait below a quarter second is a quarter second.
        let answer = resolve(
            question("a.test", DnsRecordType::A),
            &[silent.address],
            Duration::from_millis(1),
        )
        .await;
        let elapsed = started.elapsed();
        assert_eq!(answer, Err(AresError::Timeout));
        assert_eq!(silent.queries().len(), 4);
        // 250 ms, then 250-500, 500-1000 and 1000-2000 ms.
        assert!(elapsed >= Duration::from_millis(2000), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(4500), "{elapsed:?}");
        Ok(())
    }

    #[test]
    fn rounds_wait_twice_as_long_cut_by_up_to_half() {
        let first = Duration::from_millis(400);
        assert_eq!(round_wait(first, 0), first);
        for round in 1..4u32 {
            let longest = first * 2u32.pow(round);
            let wait = round_wait(first, round as usize);
            assert!(
                wait <= longest && wait >= (longest / 2).max(first),
                "{round}: {wait:?}"
            );
        }
    }

    #[tokio::test]
    async fn answers_that_are_not_this_querys_are_skipped_and_garbage_is_bad() -> TestResult {
        // A stray datagram with another ID comes first.
        let server = FakeDns::start_answering_twice(|query| {
            let mut stray = dns_reply(query, 0, &[(None, A, 60, vec![10, 9, 9, 9])]);
            stray[0] ^= 0xff;
            (stray, zone(query).unwrap_or_default())
        })
        .await?;
        let answer = resolve(
            question("a.test", DnsRecordType::A),
            &[server.address],
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(records(&answer).len(), 2);

        for garbage in ["malformed.test", "endless.test"] {
            let server = FakeDns::start(zone).await?;
            let asked = question(garbage, DnsRecordType::A);
            let answer = resolve(asked, &[server.address], Duration::from_millis(250)).await;
            // c-ares closes the connection on garbage and asks again.
            assert_eq!(
                answer.map_err(|error| error.message(asked)),
                Err(format!("queryA EBADRESP {garbage}"))
            );
            assert_eq!(server.queries().len(), 4);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_truncated_answer_is_asked_again_over_tcp() -> TestResult {
        let server = FakeDns::start_with_tcp(
            |query| Some(dns_reply(query, DNS_FLAG_TC, &[])),
            |query| zone(query).unwrap_or_default(),
        )
        .await?;
        let answer = resolve(
            question("a.test", DnsRecordType::A),
            &[server.address],
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(records(&answer).len(), 2);
        assert_eq!(server.tcp_queries(), server.queries());
        Ok(())
    }

    #[tokio::test]
    async fn a_check_reports_the_records_and_its_attempt() -> TestResult {
        let server = FakeDns::start(zone).await?;
        let servers = [server.address];
        let online_check = self_hosted();
        let res = query_dns(
            question("a.test", DnsRecordType::A),
            check(&servers, &online_check),
        )
        .await
        .ok_or("no result")?;
        assert!(res.is_online);
        assert_eq!(res.failure_cause, "");
        assert_eq!(res.records.len(), 2);
        assert_eq!(res.is_timeout, None);
        assert_eq!(res.is_dnssec_valid, None);
        assert_eq!(res.total_attempts, Some(1));
        assert_eq!(res.response_time_in_ms, res.response_time_in_ms.ceil());
        let attempts = res.probe_attempts.ok_or("no attempts")?;
        assert!(attempts
            .first()
            .is_some_and(|attempt| attempt.is_online && attempt.failure_cause.is_none()));
        // The main query carries no DNSSEC OPT record (c-ares sends none).
        assert!(server.queries().iter().all(|query| query[11] == 0));
        Ok(())
    }

    #[tokio::test]
    async fn a_failing_check_is_tried_again_a_second_later_and_reports_the_error() -> TestResult {
        let server = FakeDns::start(zone).await?;
        let servers = [server.address];
        let online_check = self_hosted();
        let started = Instant::now();
        let res = query_dns(
            question("nx.test", DnsRecordType::MX),
            DnsCheck {
                retries: 1,
                ..check(&servers, &online_check)
            },
        )
        .await
        .ok_or("no result")?;
        assert!(started.elapsed() >= RETRY_PAUSE);
        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.failure_cause, "queryMx ENOTFOUND nx.test");
        assert!(res.records.is_empty());
        assert_eq!(res.total_attempts, Some(2));
        let attempts = res.probe_attempts.ok_or("no attempts")?;
        assert_eq!(
            attempts
                .iter()
                .map(|attempt| (attempt.attempt_number, attempt.failure_cause.clone()))
                .collect::<Vec<_>>(),
            vec![
                (1, Some("queryMx ENOTFOUND nx.test".to_string())),
                (2, Some("queryMx ENOTFOUND nx.test".to_string())),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_name_without_a_record_of_the_type_is_offline_after_every_retry() -> TestResult {
        let server = FakeDns::start(zone).await?;
        let servers = [server.address];
        let online_check = self_hosted();
        for (record_type, failure) in [
            (
                DnsRecordType::A,
                "queryA ENODATA onlyalias.test: the name has no A record",
            ),
            (
                DnsRecordType::AAAA,
                "queryAaaa ENODATA onlyalias.test: the name has no AAAA record",
            ),
            (
                DnsRecordType::MX,
                "queryMx ENODATA onlyalias.test: the name has no MX record",
            ),
        ] {
            let once_more = DnsCheck {
                retries: 1,
                ..check(&servers, &online_check)
            };
            let res = query_dns(question("onlyalias.test", record_type), once_more).await;
            let res = res.ok_or("no result")?;
            assert!(!res.is_online && res.records.is_empty());
            assert_eq!(res.is_timeout, Some(false));
            assert_eq!(res.failure_cause, failure);
            assert_eq!(res.total_attempts, Some(2));
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_timeout_is_reported_when_no_server_answers_in_time() -> TestResult {
        let silent = FakeDns::start(|_| None).await?;
        let answering = FakeDns::start(zone).await?;
        let online_check = self_hosted();
        // Four tries a quarter second apart at least.
        let servers = [silent.address, silent.address];
        let res = query_dns(
            question("a.test", DnsRecordType::A),
            check(&servers, &online_check),
        )
        .await
        .ok_or("no result")?;
        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(
            res.failure_cause,
            "Request was tried 1 times and it timed out."
        );
        // The name does not say it: this one does not exist.
        let servers = [answering.address];
        let res = query_dns(
            question("timeout.nx.test", DnsRecordType::A),
            check(&servers, &online_check),
        )
        .await
        .ok_or("no result")?;
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.failure_cause, "queryA ENOTFOUND timeout.nx.test");
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_is_offline_reports_nothing() -> TestResult {
        let server = FakeDns::start(zone).await?;
        let servers = [server.address];
        let closed = ou_runtime::testing::address_of_its_own()?;
        let online_check = OnlineCheck::asking(vec![format!("http://{closed}/")]);
        assert!(query_dns(
            question("nx.test", DnsRecordType::A),
            check(&servers, &online_check)
        )
        .await
        .is_none());
        Ok(())
    }

    #[tokio::test]
    async fn dnssec_is_asked_of_its_server_only_when_the_step_wants_it() -> TestResult {
        let server = FakeDns::start(zone).await?;
        let servers = [server.address];
        let online_check = self_hosted();
        let validated = question("validated.test", DnsRecordType::A);
        let res = query_dns(
            validated,
            DnsCheck {
                dnssec_server: Some(server.address),
                ..check(&servers, &online_check)
            },
        )
        .await
        .ok_or("no result")?;
        assert_eq!(res.is_dnssec_valid, Some(true));
        // The DNSSEC query asks with the DO bit (in an OPT record) and the AD bit.
        let queries = server.queries();
        let dnssec_query = queries.last().ok_or("no DNSSEC query")?;
        assert_eq!((dnssec_query[3] & 0x20, dnssec_query[11]), (0x20, 1));

        let res = query_dns(
            question("a.test", DnsRecordType::A),
            DnsCheck {
                dnssec_server: Some(server.address),
                ..check(&servers, &online_check)
            },
        )
        .await
        .ok_or("no result")?;
        assert_eq!(res.is_dnssec_valid, Some(false));

        let silent = FakeDns::start(|_| None).await?;
        let res = query_dns(
            validated,
            DnsCheck {
                dnssec_server: Some(silent.address),
                ..check(&servers, &online_check)
            },
        )
        .await
        .ok_or("no result")?;
        assert_eq!(res.is_dnssec_valid, None);
        Ok(())
    }

    #[test]
    fn the_dnssec_server_is_the_steps_or_the_fallback_when_the_step_wants_it() -> TestResult {
        let named: SocketAddr = "127.0.0.1:5353".parse()?;
        let fallback: SocketAddr = "127.0.0.2:53".parse()?;
        let a = question("example.com", DnsRecordType::A);
        let asked = serde_json::json!({ "checkDnssec": true });
        assert_eq!(dnssec_server(&asked, a, None, fallback), Some(fallback));
        assert_eq!(
            dnssec_server(&asked, a, Some(("ns.example", named)), fallback),
            Some(named)
        );
        assert_eq!(
            dnssec_server(
                &serde_json::json!({ "checkDnssec": false }),
                a,
                None,
                fallback
            ),
            None
        );
        assert_eq!(
            dnssec_server(&serde_json::json!({}), a, None, fallback),
            None
        );
        let reading = serde_json::json!({ "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [
            { "value": { "filters": [{ "checkOn": "Response Time" }] } },
            { "value": {} },
            { "value": { "filters": [{ "checkOn": "DNSSEC Is Valid" }] } },
        ] } } });
        assert_eq!(dnssec_server(&reading, a, None, fallback), Some(fallback));
        // Names the TS probe does not hand to dig.
        assert_eq!(
            dnssec_server(
                &asked,
                question("_dmarc.example.com", DnsRecordType::TXT),
                None,
                fallback
            ),
            None
        );
        assert_eq!(
            dnssec_server(&asked, a, Some(("::1", named)), fallback),
            None
        );
        Ok(())
    }

    #[test]
    fn names_are_handed_to_dig_as_the_ts_probe_hands_them() {
        for name in [
            "example.com",
            "a",
            "1.2.3.4",
            "x-y.example",
            "2001:db8:0:0:0:0:0:1",
            "::",
            "fe80::1",
            ":1",
            "1:2::3:4",
        ] {
            assert!(is_hostname_or_ip(name), "{name}");
        }
        let long = format!("{}.com", "a".repeat(250));
        for name in [
            "",
            "-example.com",
            "example.com.",
            "_srv.example.com",
            "a b",
            "::1",
            "1::",
            "2001:db8::",
            "12345::1",
            "1:2",
            &long,
        ] {
            assert!(!is_hostname_or_ip(name), "{name}");
        }
    }
}
