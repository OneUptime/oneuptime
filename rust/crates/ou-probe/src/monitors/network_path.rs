//! The route from this probe to a host, hop by hop (`NetworkPathMonitor.ts`): a DNS lookup and
//! `traceroute`, after a network check that failed and when somebody asks for the route to a
//! network device.

use crate::discovery::names_of;
use crate::monitors::network::HostResolver;
use crate::monitors::ping::{js_prefix, SendFailure};
use crate::wire::{DnsLookupResult, NetworkPathTrace, TraceRoute, TraceRouteHop};
use chrono::Utc;
use ou_http_kit::{classify_ip, AddressTier, SsrfPolicy};
use ou_runtime::app_metrics::probe as metrics;
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

/// How many hops the route to a host is followed after its check failed (`Monitor.ts`).
pub(crate) const MAX_HOPS_AFTER_A_FAILED_CHECK: u32 = 20;
/// How many the route to a network device is, when the server does not say.
pub(crate) const DEFAULT_MAX_HOPS: u32 = 30;
/// The most hops `traceroute` takes.
const MOST_HOPS: u32 = 255;
/// How many packets `traceroute` sends to each hop, and how many it has under way at a time.
const PACKETS_PER_HOP: u32 = 3;
const PACKETS_AT_ONCE: u32 = 16;
/// How long it waits for the answer to a packet, in seconds, when there is time for it.
const ANSWER_WAIT_SECS: u64 = 3;
/// How long the names of the routers are waited for.
const NAMES_WAIT: Duration = Duration::from_secs(2);
/// The longest error of `traceroute` that is shown.
const MAX_ERROR_CHARS: usize = 500;

/// A route to trace.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RouteTo<'a> {
    /// The host, as its monitor or its device names it.
    pub(crate) destination: &'a str,
    pub(crate) max_hops: u32,
    /// How long it may take, with the lookups.
    pub(crate) timeout: Duration,
    /// The policy of a probe that does not tell the addresses of its own network.
    pub(crate) policy: Option<&'a SsrfPolicy>,
}

/// Where the names of the routers come from, and how long they are waited for.
#[derive(Debug, Clone)]
struct RouterNames {
    hosts_file: PathBuf,
    resolv_conf: PathBuf,
    wait: Duration,
}

/// Traces routes, a few at a time.
#[derive(Debug, Clone)]
pub(crate) struct NetworkPathMonitor {
    concurrency_sem: Arc<Semaphore>,
    max_concurrent_traces: usize,
    traceroute_program: PathBuf,
    router_names: RouterNames,
}

impl NetworkPathMonitor {
    /// At most `max_concurrent_traces` at a time, and at least one.
    pub(crate) fn new(max_concurrent_traces: usize) -> Self {
        let cap = max_concurrent_traces.max(1);
        Self {
            concurrency_sem: Arc::new(Semaphore::new(cap)),
            max_concurrent_traces: cap,
            traceroute_program: PathBuf::from("traceroute"),
            router_names: RouterNames {
                hosts_file: PathBuf::from("/etc/hosts"),
                resolv_conf: PathBuf::from("/etc/resolv.conf"),
                wait: NAMES_WAIT,
            },
        }
    }

    /// Runs `program` in place of `traceroute`, and looks up no names of routers.
    #[cfg(test)]
    pub(crate) fn with_traceroute_program(mut self, program: PathBuf) -> Self {
        self.traceroute_program = program;
        self.router_names.wait = Duration::ZERO;
        self
    }

    /// Traces the route to the first of `addresses`, the ones its host was approved with. The
    /// host is not looked up again: its name may have another address by now.
    pub(crate) async fn diagnose_pinned(
        &self,
        addresses: &[IpAddr],
        route: RouteTo<'_>,
    ) -> NetworkPathTrace {
        let Ok(_permit) = self.concurrency_sem.try_acquire() else {
            return self.skipped(route.destination);
        };
        let found = Ok(addresses.to_vec());
        self.diagnose_found(found, Duration::ZERO, route).await
    }

    /// Looks the host up through `resolver`, and traces the route to its address.
    pub(crate) async fn diagnose(
        &self,
        resolver: &dyn HostResolver,
        route: RouteTo<'_>,
    ) -> NetworkPathTrace {
        let Ok(_permit) = self.concurrency_sem.try_acquire() else {
            return self.skipped(route.destination);
        };
        if let Ok(address) = route.destination.parse::<IpAddr>() {
            let found = Ok(vec![address]);
            return self.diagnose_found(found, Duration::ZERO, route).await;
        }
        let started = Instant::now();
        let lookup = resolver.lookup(route.destination, 80);
        let found = match tokio::time::timeout(route.timeout, lookup).await {
            Ok(Ok(found)) => Ok(found.iter().map(SocketAddr::ip).collect()),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("DNS lookup timed out".to_string()),
        };
        self.diagnose_found(found, started.elapsed(), route).await
    }

    /// What the lookup of the host, which took `took`, came to, and the route to the first
    /// address it found.
    async fn diagnose_found(
        &self,
        found: Result<Vec<IpAddr>, String>,
        took: Duration,
        route: RouteTo<'_>,
    ) -> NetworkPathTrace {
        let (addresses, error_message) = match found {
            Ok(found) if found.is_empty() => (found, Some("DNS returned no addresses".to_string())),
            Ok(found) => (ipv4_first(found), None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let trace_route = match addresses.first() {
            Some(address) => {
                let left = route.timeout.saturating_sub(took);
                Some(self.trace(*address, route, left).await)
            }
            None => None,
        };
        NetworkPathTrace {
            dns_lookup: Some(DnsLookupResult {
                host_name: route.destination.to_string(),
                resolved_addresses: addresses.iter().map(IpAddr::to_string).collect(),
                resolved_in_ms: took.as_secs_f64() * 1000.0,
                is_success: error_message.is_none(),
                error_message,
            }),
            trace_route,
            timestamp: Utc::now(),
        }
    }

    /// What is said of a route that is not traced because too many others are.
    fn skipped(&self, destination: &str) -> NetworkPathTrace {
        metrics::TRACEROUTE_SKIPPED_COUNT.add(1.0, &[]);
        NetworkPathTrace {
            dns_lookup: None,
            trace_route: Some(TraceRoute {
                hops: Vec::new(),
                destination_address: destination.to_string(),
                destination_host_name: None,
                is_complete: false,
                total_hops: 0,
                failed_hop: None,
                failure_message: Some(format!(
                    "Network path trace skipped: probe reached its limit of {} concurrent traceroutes.",
                    self.max_concurrent_traces
                )),
            }),
            timestamp: Utc::now(),
        }
    }

    /// The route to `address` with the names of its routers, traced within `timeout`.
    async fn trace(&self, address: IpAddr, route: RouteTo<'_>, timeout: Duration) -> TraceRoute {
        // The names are looked up last, so some of the time is kept for them.
        let names_wait = self.router_names.wait.min(timeout / 4);
        let (output, why_it_stopped) = self
            .run_traceroute(address, route, timeout.saturating_sub(names_wait))
            .await;
        let mut hops: Vec<TraceRouteHop> = output
            .lines()
            .filter_map(|line| read_hop(line, address))
            .collect();
        let is_complete = hops
            .iter()
            .any(|hop| address_of(hop) == Some(address.to_canonical()));
        let (failed_hop, failure_message) = if is_complete {
            (None, None)
        } else {
            let failed_hop = broken_at(&hops);
            let silent = || failed_hop.map(|hop| format!("Hop {hop} timed out"));
            (failed_hop, why_it_stopped.or_else(silent))
        };
        if let Some(policy) = route.policy {
            hide_own_network(&mut hops, policy);
        }
        self.name_routers(&mut hops, names_wait).await;
        TraceRoute {
            total_hops: hops.len(),
            hops,
            destination_address: address.to_string(),
            destination_host_name: Some(route.destination.to_string()),
            is_complete,
            failed_hop,
            failure_message,
        }
    }

    /// What `traceroute` writes, and why it did not come to its end, if it did not. It writes
    /// each hop as soon as it knows it, so one that runs out of time has written some.
    async fn run_traceroute(
        &self,
        address: IpAddr,
        route: RouteTo<'_>,
        limit: Duration,
    ) -> (String, Option<String>) {
        let max_hops = route.max_hops.clamp(1, MOST_HOPS);
        let started = Command::new(&self.traceroute_program)
            .args(["-n", "-m", &max_hops.to_string()])
            .args(["-w", &answer_wait_secs(max_hops, limit).to_string()])
            .arg(address.to_string())
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let mut child = match started {
            Ok(child) => child,
            Err(error) => return (String::new(), Some(could_not_run(&error))),
        };
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        let ended = tokio::time::timeout(limit, async {
            tokio::join!(read_on(stdout, &mut output), read_on(stderr, &mut errors));
            child.wait().await
        })
        .await;
        let why_it_stopped = match ended {
            Ok(Ok(status)) if status.success() => None,
            Ok(Ok(status)) => {
                let errors = String::from_utf8_lossy(&errors);
                Some(what_went_wrong(&errors, status, route.destination, address))
            }
            Ok(Err(error)) => Some(could_not_run(&error)),
            Err(_) => Some("Traceroute timed out".to_string()),
        };
        let output = String::from_utf8_lossy(&output).into_owned();
        (output, why_it_stopped)
    }

    /// Gives the hops the names of their routers, as far as these come `within` that time.
    async fn name_routers(&self, hops: &mut [TraceRouteHop], within: Duration) {
        let addresses: BTreeSet<IpAddr> = hops.iter().filter_map(address_of).collect();
        if within.is_zero() || addresses.is_empty() {
            return;
        }
        let from = &self.router_names;
        let names = names_of(addresses, &from.hosts_file, &from.resolv_conf, within).await;
        for hop in hops {
            hop.host_name = address_of(hop).and_then(|address| names.get(&address).cloned());
        }
    }
}

/// Each address once, the IPv4 ones first: `traceroute` takes a name to its IPv4 address when it
/// has one (`DEFAULT_AF` in Debian's).
fn ipv4_first(found: Vec<IpAddr>) -> Vec<IpAddr> {
    let (ipv4, ipv6): (Vec<IpAddr>, Vec<IpAddr>) = found.into_iter().partition(IpAddr::is_ipv4);
    let mut addresses: Vec<IpAddr> = Vec::new();
    for address in ipv4.into_iter().chain(ipv6) {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    addresses
}

/// How long `traceroute` waits for each answer, in whole seconds: three, or less when a route on
/// which nobody answers would then take longer than `limit`.
fn answer_wait_secs(max_hops: u32, limit: Duration) -> u64 {
    let rounds = u64::from((max_hops * PACKETS_PER_HOP).div_ceil(PACKETS_AT_ONCE));
    (limit.as_secs() / rounds).clamp(1, ANSWER_WAIT_SECS)
}

/// Adds to `into` what comes `from` there, as it comes, up to its end.
async fn read_on(from: Option<impl AsyncRead + Unpin>, into: &mut Vec<u8>) {
    let Some(mut from) = from else { return };
    while from.read_buf(into).await.is_ok_and(|read| read > 0) {}
}

fn could_not_run(error: &std::io::Error) -> String {
    if error.kind() == ErrorKind::NotFound {
        return "Traceroute could not run: this probe has no traceroute program.".to_string();
    }
    format!("Traceroute could not run: {error}.")
}

/// Why a `traceroute` that ended with an error did (`getTracerouteFailureMessage`). One that
/// could not send says nothing about the route: that is a failure of the probe.
fn what_went_wrong(errors: &str, status: ExitStatus, destination: &str, address: IpAddr) -> String {
    if let Some(failure) = SendFailure::in_output(errors) {
        let clause = failure.clause(destination, address.is_ipv6());
        return format!("Traceroute could not run: {clause}.");
    }
    match errors.trim() {
        "" => format!("Traceroute did not finish ({status})."),
        errors => js_prefix(errors, MAX_ERROR_CHARS),
    }
}

/// A line of `traceroute -n`: ` 3  10.0.0.1  1.234 ms  1.100 ms *`, ` 4  * * *` when nobody
/// answered, or ` 5  10.0.1.1  1.2 ms 10.0.2.1  1.3 ms  1.4 ms` when the packets went different
/// ways. Nothing for any other line.
fn read_hop(line: &str, destination: IpAddr) -> Option<TraceRouteHop> {
    let mut words = line.split_whitespace();
    let hop_number: u32 = words.next()?.parse().ok()?;
    let mut answers: Vec<(IpAddr, Option<f64>)> = Vec::new();
    let mut is_silent = false;
    let mut number = None;
    for word in words {
        is_silent |= word == "*";
        if let Some(address) = printed_address(word) {
            if answers.last().is_none_or(|(last, _)| *last != address) {
                answers.push((address, None));
            }
        } else if word == "ms" {
            if let Some((_, time)) = answers.last_mut() {
                *time = time.or(number);
            }
        }
        number = word.parse::<f64>().ok();
    }
    // The host has been reached when one of the ways led to it.
    let answer = answers
        .iter()
        .find(|(address, _)| address.to_canonical() == destination.to_canonical())
        .or(answers.first());
    if answer.is_none() && !is_silent {
        return None;
    }
    Some(TraceRouteHop {
        hop_number,
        address: answer.map(|(address, _)| address.to_string()),
        host_name: None,
        round_trip_time_in_ms: answer.and_then(|(_, time)| *time),
        is_timeout: answer.is_none(),
    })
}

/// The address `word` is, without the interface a link-local one has behind it
/// (`fe80::1%eth0`).
fn printed_address(word: &str) -> Option<IpAddr> {
    let word = word.trim_matches(['(', ')']);
    word.split('%').next()?.parse().ok()
}

fn address_of(hop: &TraceRouteHop) -> Option<IpAddr> {
    let address: IpAddr = hop.address.as_deref()?.parse().ok()?;
    Some(address.to_canonical())
}

/// The hop a route breaks at: the first silent one behind the last that answered. A router that
/// does not answer while others behind it do has passed the packets on.
fn broken_at(hops: &[TraceRouteHop]) -> Option<u32> {
    let first_behind = hops
        .iter()
        .rposition(|hop| !hop.is_timeout)
        .map_or(0, |last| last + 1);
    hops.get(first_behind).map(|hop| hop.hop_number)
}

/// Leaves out the addresses that are not public, those of its own network, on a probe whose
/// `policy` keeps it from private ones: one that OneUptime hosts for everybody.
fn hide_own_network(hops: &mut [TraceRouteHop], policy: &SsrfPolicy) {
    if policy.allow_private_networks {
        return;
    }
    for hop in hops {
        let is_told = address_of(hop).is_some_and(|address| {
            classify_ip(address) == AddressTier::Public
                || policy
                    .allowlist
                    .iter()
                    .any(|entry| entry.matches_ip(address))
        });
        if !is_told {
            hop.address = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::network::SystemResolver;
    use crate::test_support::{
        dns_name, dns_question, dns_reply, hanging_script_fifo, read_until_script_exits,
        write_script, FakeDns, FakeResolver, HANGING_SCRIPT,
    };

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const PTR: u16 = 12;
    const NO_SUCH_NAME: u16 = 3;

    fn to(destination: &str) -> RouteTo<'_> {
        RouteTo {
            destination,
            max_hops: MAX_HOPS_AFTER_A_FAILED_CHECK,
            timeout: Duration::from_secs(20),
            policy: None,
        }
    }

    /// The route to `destination` when `script` runs in place of `traceroute`.
    async fn traced(script: &str, destination: &str) -> TestResult<TraceRoute> {
        let dir = tempfile::tempdir()?;
        let traceroute = write_script(dir.path(), "traceroute", script)?;
        NetworkPathMonitor::new(1)
            .with_traceroute_program(traceroute)
            .diagnose(&SystemResolver, to(destination))
            .await
            .trace_route
            .ok_or_else(|| "no route".into())
    }

    /// The same when `traceroute` writes these hops.
    async fn traced_as(hops: &str, destination: &str) -> TestResult<TraceRoute> {
        let header = format!("traceroute to {destination} ({destination}), 20 hops max");
        let script = format!("cat <<'OUTPUT'\n{header}, 60 byte packets\n{hops}\nOUTPUT");
        traced(&script, destination).await
    }

    #[tokio::test]
    async fn a_route_breaks_at_the_first_silent_hop_behind_the_last_answer() -> TestResult {
        let route = traced_as(
            " 1  192.168.1.1  0.512 ms  0.433 ms  0.401 ms\n 2  * * *\n \
             3  10.1.0.1  4.120 ms *  4.011 ms\n 4  * * *\n 5  * * *\n 6  * * *",
            "10.0.0.9",
        )
        .await?;
        assert_eq!(route.failed_hop, Some(4));
        assert_eq!(route.failure_message.as_deref(), Some("Hop 4 timed out"));
        assert!(!route.is_complete);
        assert_eq!(route.total_hops, 6);
        let silent: Vec<u32> = route
            .hops
            .iter()
            .filter(|hop| hop.is_timeout)
            .map(|hop| hop.hop_number)
            .collect();
        assert_eq!(silent, [2, 4, 5, 6]);
        assert_eq!(route.hops[2].address.as_deref(), Some("10.1.0.1"));
        assert_eq!(route.hops[2].round_trip_time_in_ms, Some(4.12));

        let nobody = traced_as(" 1  * * *\n 2  * * *", "10.0.0.9").await?;
        assert_eq!(nobody.failed_hop, Some(1));
        // A router that says there is no way on has answered, and so has every hop.
        let no_way_on = " 1  192.168.1.1  0.5 ms\n 2  10.1.0.1  3.1 ms !H  3.0 ms !H  2.9 ms !H";
        let no_way_on = traced_as(no_way_on, "10.0.0.9").await?;
        assert_eq!((no_way_on.total_hops, no_way_on.is_complete), (2, false));
        assert_eq!(
            (no_way_on.failed_hop, no_way_on.failure_message),
            (None, None)
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_route_that_reaches_the_host_did_not_break_at_a_silent_router() -> TestResult {
        for (hops, destination, time) in [
            (
                " 1  192.168.1.1  0.5 ms\n 2  * * *\n 3  10.0.0.9  12.4 ms  12.1 ms  12.0 ms",
                "10.0.0.9",
                12.4,
            ),
            // The packets went different ways, and one of them was there after three hops.
            (
                " 1  * * *\n 2  * * *\n 3  10.1.0.1  3.1 ms 10.0.0.9  3.4 ms  3.3 ms",
                "10.0.0.9",
                3.4,
            ),
            (
                " 1  fe80::1%eth0  0.5 ms\n 2  * * *\n 3  2001:db8:0:0:0:0:0:9  1.5 ms *",
                "2001:db8::9",
                1.5,
            ),
        ] {
            let route = traced_as(hops, destination).await?;
            assert!(route.is_complete, "{route:?}");
            assert_eq!(route.failed_hop, None, "{route:?}");
            assert_eq!(route.failure_message, None, "{route:?}");
            assert_eq!(route.hops[2].address.as_deref(), Some(destination));
            assert_eq!(route.hops[2].round_trip_time_in_ms, Some(time));
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_traceroute_that_could_not_run_says_why() -> TestResult {
        for (destination, errors, expected) in [
            (
                "2001:db8::9",
                "connect: Cannot assign requested address",
                "Traceroute could not run: this probe cannot send IPv6 traffic (connect: Cannot assign requested address).",
            ),
            (
                "2001:db8::9",
                "connect: Network is unreachable",
                "Traceroute could not run: this probe cannot send IPv6 traffic (connect: Network is unreachable).",
            ),
            (
                "192.0.2.1",
                "connect: Network is unreachable",
                "Traceroute could not run: this probe has no route to 192.0.2.1 (connect: Network is unreachable).",
            ),
            (
                "192.0.2.1",
                "send: Operation not permitted",
                "send: Operation not permitted",
            ),
            (
                "192.0.2.1",
                "",
                "Traceroute did not finish (exit status: 1).",
            ),
        ] {
            let script = format!("echo 'traceroute to it'\nprintf '\\n{errors}\\n' >&2\nexit 1");
            let route = traced(&script, destination).await?;
            assert_eq!(route.failure_message.as_deref(), Some(expected));
            assert!(route.hops.is_empty() && !route.is_complete);
            assert_eq!(route.failed_hop, None);
        }
        let missing = NetworkPathMonitor::new(1)
            .with_traceroute_program(PathBuf::from("/nonexistent/traceroute"))
            .diagnose(&SystemResolver, to("10.0.0.9"))
            .await;
        assert_eq!(
            missing.trace_route.and_then(|route| route.failure_message),
            Some("Traceroute could not run: this probe has no traceroute program.".to_string())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_traceroute_that_does_not_end_is_ended_and_keeps_the_hops_it_has() -> TestResult {
        let dir = tempfile::tempdir()?;
        let hops = " 1  192.168.1.1  0.5 ms\\n 2  10.1.0.1  4.1 ms\\n 3  * *";
        let script = format!("printf 'traceroute to 10.0.0.9\\n{hops}'\n{HANGING_SCRIPT}");
        let traceroute = write_script(dir.path(), "traceroute", &script)?;
        let mut fifo = hanging_script_fifo(&traceroute)?;

        let route = NetworkPathMonitor::new(1)
            .with_traceroute_program(traceroute)
            .diagnose(
                &SystemResolver,
                RouteTo {
                    timeout: Duration::from_secs(3),
                    ..to("10.0.0.9")
                },
            )
            .await
            .trace_route
            .ok_or("no route")?;

        assert_eq!(
            route.failure_message.as_deref(),
            Some("Traceroute timed out")
        );
        assert_eq!((route.total_hops, route.failed_hop), (3, Some(3)));
        assert_eq!(route.hops[1].address.as_deref(), Some("10.1.0.1"));
        // It does not run on past the number of traces a probe runs at once.
        assert_eq!(read_until_script_exits(&mut fifo).await?, "started\n");
        Ok(())
    }

    /// `answer_wait_secs` for a trace of so many hops in so many milliseconds.
    fn wait_of(max_hops: u32, limit_ms: u64) -> u64 {
        answer_wait_secs(max_hops, Duration::from_millis(limit_ms))
    }

    #[tokio::test]
    async fn a_route_is_traced_for_as_many_hops_as_asked_and_in_the_time_there_is() -> TestResult {
        // 60 packets, 16 at a time: four waits when nobody answers.
        assert_eq!(wait_of(20, 18_000), 3);
        assert_eq!(wait_of(20, 8_000), 2);
        assert_eq!(wait_of(20, 1_500), 1);
        assert_eq!(wait_of(30, 28_000), 3);

        let dir = tempfile::tempdir()?;
        let script = "printf '%s\\n' \"$*\" >> \"$0.args\"\necho ' 1  10.0.0.9  0.5 ms'";
        let traceroute = write_script(dir.path(), "traceroute", script)?;
        let paths = NetworkPathMonitor::new(1).with_traceroute_program(traceroute);
        // A name with IPv6 and IPv4 addresses: IPv4 is what gets traced.
        let resolver = FakeResolver::answering(&[
            "2001:db8::9".parse()?,
            "10.0.0.9".parse()?,
            "10.0.0.9".parse()?,
        ]);
        let trace = paths.diagnose(&resolver, to("app.example.com")).await;
        let dns = trace.dns_lookup.ok_or("no lookup")?;
        assert!(dns.is_success);
        assert_eq!(dns.resolved_addresses, ["10.0.0.9", "2001:db8::9"]);
        let route = trace.trace_route.ok_or("no route")?;
        assert_eq!(route.destination_address, "10.0.0.9");
        assert_eq!(
            route.destination_host_name.as_deref(),
            Some("app.example.com")
        );

        let addresses: [IpAddr; 1] = ["2001:db8::9".parse()?];
        for max_hops in [0, 1_000] {
            let route = RouteTo {
                max_hops,
                timeout: Duration::from_secs(4),
                ..to("app.example.com")
            };
            paths.diagnose_pinned(&addresses, route).await;
        }
        let args = std::fs::read_to_string(dir.path().join("traceroute.args"))?;
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
                "-n -m 20 -w 3 10.0.0.9",
                "-n -m 1 -w 3 2001:db8::9",
                "-n -m 255 -w 1 2001:db8::9"
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn routers_have_their_names_and_a_hosted_probe_keeps_its_own_network_to_itself(
    ) -> TestResult {
        let dns = FakeDns::start_replying(|query| {
            let name = match dns_question(query).as_str() {
                "1.0.96.10.in-addr.arpa" => "gateway.example.com",
                "1.216.184.93.in-addr.arpa" => "edge.example.net",
                _ => return vec![dns_reply(query, NO_SUCH_NAME, &[])],
            };
            vec![dns_reply(query, 0, &[(None, PTR, 300, dns_name(name))])]
        })
        .await?;
        let dir = tempfile::tempdir()?;
        let hosts_file = dir.path().join("hosts");
        std::fs::write(&hosts_file, "93.184.216.2 border.example.com\n")?;
        let resolv_conf = dir.path().join("resolv.conf");
        std::fs::write(&resolv_conf, format!("nameserver {}\n", dns.address))?;
        let script = "echo ' 1  10.96.0.1  0.3 ms'\necho ' 2  93.184.216.1  4.1 ms'\n\
                      echo ' 3  * * *'\necho ' 4  93.184.216.2  8.0 ms'\n\
                      echo ' 5  93.184.216.34  12.4 ms'";
        let traceroute = write_script(dir.path(), "traceroute", script)?;
        let mut paths = NetworkPathMonitor::new(1).with_traceroute_program(traceroute);
        paths.router_names = RouterNames {
            hosts_file,
            resolv_conf,
            wait: Duration::from_secs(5),
        };
        let hosted = SsrfPolicy {
            allow_private_networks: false,
            ..SsrfPolicy::default()
        };

        for (policy, first) in [
            (Some(&hosted), (None, None)),
            (None, (Some("10.96.0.1"), Some("gateway.example.com"))),
        ] {
            let route = RouteTo {
                policy,
                ..to("93.184.216.34")
            };
            let trace = paths.diagnose(&SystemResolver, route).await;
            let hops = trace.trace_route.ok_or("no route")?.hops;
            let told: Vec<(Option<&str>, Option<&str>)> = hops
                .iter()
                .map(|hop| (hop.address.as_deref(), hop.host_name.as_deref()))
                .collect();
            assert_eq!(
                told,
                [
                    first,
                    (Some("93.184.216.1"), Some("edge.example.net")),
                    (None, None),
                    (Some("93.184.216.2"), Some("border.example.com")),
                    (Some("93.184.216.34"), None),
                ]
            );
            assert_eq!(hops[0].round_trip_time_in_ms, Some(0.3));
            let has_asked = dns
                .queries()
                .iter()
                .any(|query| dns_question(query) == "1.0.96.10.in-addr.arpa");
            assert_eq!(has_asked, policy.is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_address_is_not_looked_up() -> TestResult {
        let trace = NetworkPathMonitor::new(0)
            .with_traceroute_program(PathBuf::from("/nonexistent/traceroute"))
            .diagnose(&FakeResolver::hanging(), to("127.0.0.1"))
            .await;
        let dns = trace.dns_lookup.ok_or("no lookup")?;
        assert!(dns.is_success);
        assert_eq!(dns.resolved_addresses, ["127.0.0.1"]);
        assert_eq!(dns.resolved_in_ms, 0.0);
        Ok(())
    }

    #[tokio::test]
    async fn a_host_without_an_address_has_no_route() -> TestResult {
        for (resolver, timeout, error) in [
            (
                FakeResolver::answering(&[]),
                Duration::from_secs(5),
                "DNS returned no addresses",
            ),
            (
                FakeResolver::failing("Name or service not known"),
                Duration::from_secs(5),
                "Name or service not known",
            ),
            (
                FakeResolver::hanging(),
                Duration::from_millis(50),
                "DNS lookup timed out",
            ),
        ] {
            let route = RouteTo {
                timeout,
                ..to("nx.example.com")
            };
            let trace = NetworkPathMonitor::new(1).diagnose(&resolver, route).await;
            let dns = trace.dns_lookup.ok_or("no lookup")?;
            assert!(!dns.is_success);
            assert!(dns.resolved_addresses.is_empty());
            assert_eq!(dns.error_message.as_deref(), Some(error));
            assert!(trace.trace_route.is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_traceroute_past_the_probes_limit_is_skipped_and_counted() -> TestResult {
        let paths = NetworkPathMonitor::new(1);
        let _running = paths.concurrency_sem.try_acquire()?;
        let looked_up = paths.diagnose(&SystemResolver, to("127.0.0.1")).await;
        let pinned = paths.diagnose_pinned(&[], to("127.0.0.1")).await;
        for trace in [looked_up, pinned] {
            let failure = trace.trace_route.and_then(|route| route.failure_message);
            assert!(
                failure
                    .as_deref()
                    .is_some_and(|message| message.contains("limit of 1")),
                "{failure:?}"
            );
        }
        assert_eq!(metrics::TRACEROUTE_SKIPPED_COUNT.sum_of(&[]), 2.0);
        Ok(())
    }
}
