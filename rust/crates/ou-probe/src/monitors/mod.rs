//! Unified monitor execution engines for `ou-probe`.

pub(crate) mod answers_memory;
pub(crate) mod cadence;
pub(crate) mod check_budget;
pub mod custom_code;
pub(crate) mod database;
mod device_pings;
mod directory;
mod dispatch;
pub mod dns_domain;
pub(crate) mod dns_monitor;
pub(crate) mod icmp_capability;
pub mod network;
pub(crate) mod network_path;
mod ntp_failures;
pub(crate) mod online_check;
pub(crate) mod ping;
pub(crate) mod probe_egress;
mod retry_hints;
pub(crate) mod revocation;
mod smtp_egress;
pub mod snmp;
pub(crate) mod snmp_des;
pub(crate) mod sql;
pub mod ssl;
pub mod status_page;
pub(crate) mod step_limits;
pub mod synthetic;
pub(crate) mod tls_failures;
pub mod totp;
pub mod website_api;

#[cfg(test)]
mod coverage_tests;

use crate::config::ProbeConfig;
use crate::monitors::check_budget::{cap_attempt_timeout, CheckLimit};
use crate::monitors::custom_code::{execute_custom_code, script_without_result, CustomCodeOptions};
use crate::monitors::database::{execute_database_monitor, CounterHistory, DatabaseMonitorConfig};
use crate::monitors::device_pings::{DevicePings, Reached};
use crate::monitors::dns_domain::{
    is_valid_domain, lookup_domain, normalize_domain, query_dnssec, system_dns_servers, RdapEgress,
    DEFAULT_WHOIS_SERVER, DNS_PORT,
};
use crate::monitors::dns_monitor::{
    dnssec_server, query_dns, DnsCheck, DnsQuestion, DEFAULT_DNS_RETRIES, DNSSEC_FALLBACK_SERVER,
};
use crate::monitors::icmp_capability::{IcmpCapability, IcmpStatus};
use crate::monitors::network::{
    check_port_with_resolver, query_ntp, strip_ipv6_brackets, HostResolver, PinnedHostResolver,
    PortAnswer, SystemResolver,
};
use crate::monitors::network_path::{NetworkPathMonitor, RouteTo, MAX_HOPS_AFTER_A_FAILED_CHECK};
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::ping::{ping, Echoes, PingCheck, PingProgram, PingTarget, DEVICE_RETRIES};
use crate::monitors::probe_egress::{CheckTarget, EgressReport};
use crate::monitors::retry_hints::{criteria_array, resolve_step_retry_hints, retry_hints_of};
use crate::monitors::revocation::RevocationEgress;
use crate::monitors::smtp_egress::{SmtpEgress, SMTP_PORT};
use crate::monitors::snmp::{poll_snmp_monitor, SnmpPollConfig};
use crate::monitors::sql::query::{execute_sql_query, SqlQueryConfig};
use crate::monitors::sql::{js_truthy, Onward};
use crate::monitors::ssl::{check_certificate_with_resolver, no_certificate_seen, SslCheckRequest};
use crate::monitors::status_page::{
    check_external_status_page, ExternalStatusPageConfig, PageScope,
};
use crate::monitors::step_limits::{
    can_retry, probe_timeout_failure_cause, resolve_retry_count, resolve_timeout,
    DEFAULT_REQUEST_TIMEOUT_MS, LOOKUP_REQUEST_TIMEOUT_MS, RETRY_PAUSE, SHORT_REQUEST_TIMEOUT_MS,
};
use crate::monitors::synthetic::{
    BrowserRunnerClient, BrowserRunnerEndpoint, BrowserRunnerKey, SyntheticCheck, SyntheticRuns,
};
use crate::monitors::totp::{TotpAlgorithm, TotpSecretSpec};
use crate::monitors::website_api::{
    execute_http_monitor, is_address_allowed, look_up_target_host, validate_target_host,
    ApiRequestBody, GuardedHostResolver, HeadRequestRefusals, HttpMonitorRequestConfig,
    StatusCodeRange, TargetHostCheck, MONITOR_TARGET_LABEL, OPAQUE_TARGET_FAILURE,
};
use crate::network_device::DeviceReachabilityCheck;
use crate::outbound_proxy::ProbeProxy;
use crate::trusted_ca::TrustedCas;
use crate::unreadable;
use crate::wire::{
    DatabaseMonitorResponse, DnsMonitorResponse, DnsRecordType, DnssecMonitorResponse,
    DomainLookupMethod, DomainMonitorResponse, ExternalStatusPageProviderType, NetworkPathTrace,
    NtpMonitorResponse, PingMonitorResponse, ProbeMonitorResponse, SnmpMonitorResponse,
    SqlMonitorResponse, SslMonitorResponse, TaggedDestination, TaggedPort, TraceRoute,
};
use async_trait::async_trait;
use chrono::Utc;
use http::Method;
use ou_http_kit::{Hosts, SsrfPolicy};
use ou_runtime::app_metrics::probe as metrics;
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// DNSSEC resolvers used when a monitor lists none (`MonitorStepDnssecMonitor.ts`).
const DEFAULT_DNSSEC_RESOLVERS: [&str; 3] = ["1.1.1.1", "8.8.8.8", "9.9.9.9"];

/// The monitor types whose failed check the TS probe follows with a traceroute
/// (`PATH_TRACED_MONITOR_TYPES`): their steps keep time for one.
const PATH_TRACED_MONITOR_TYPES: [&str; 4] = ["Ping", "IP", "Port", "NTP"];

/// The system resolver configuration, naming the DNS servers a DNS step without one asks.
const RESOLV_CONF_PATH: &str = "/etc/resolv.conf";

/// The retries of a Domain, DNSSEC or External Status Page step whose own setting is not a
/// usable count (`DEFAULT_RETRIES_WHEN_UNSET` of each).
const DEFAULT_LOOKUP_RETRIES: u32 = 2;

/// Why a check failed that the probe's own code failed in, outside of an attempt at it: an
/// attempt says more ([`unreadable`]).
const CHECK_NOT_READ: &str = "The probe could not read the answer to this check.";

/// What a monitor's test says when this probe is itself offline, of which a scheduled check says
/// nothing.
const PROBE_OFFLINE: &str = "This probe cannot reach the internet at the moment, so it could not \
                             check this. Pick another probe, then test again.";

/// What a monitor's test says when the answers to other checks hold the memory for the answer, of
/// which a scheduled check says nothing.
const NO_MEMORY_LEFT: &str = "This probe had no memory left to read the answer, because it is \
                              reading many large ones right now. Test again in a moment.";

/// What a path trace says that the probe's own code failed in.
const PATH_NOT_READ: &str = "The probe could not read the network path to this host.";

/// Unified monitor step executor dispatching every OneUptime monitor type.
#[derive(Debug, Clone)]
pub struct MonitorExecutor {
    /// What the requests of Website, API, External Status Page, Custom JavaScript Code and
    /// Synthetic checks are held to: `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` is about these.
    ssrf_policy: SsrfPolicy,
    /// What the host of any other check (Port, Ping, SSL Certificate, DNS, a database, SNMP, a
    /// network device, ...) is held to: nothing (`None`), whatever the setting says, as in the
    /// TS probe. Such a check is how a probe watches the machines of the network it is in. Only
    /// a probe OneUptime hosts, where projects that do not trust each other share that network,
    /// refuses all but public addresses ([`ProbeConfig::is_multi_tenant_global_probe`]).
    target_policy: Option<SsrfPolicy>,
    /// What the servers a Domain check asks are held to. A registry's answer names the next
    /// server, and registries are on the internet. Its `opaque_errors` is on only for a probe
    /// that projects share: see [`ProbeConfig::is_shared_probe`].
    registry_policy: SsrfPolicy,
    private_network_hint: String,
    /// The certificate authorities of your own every check over TLS trusts beside the
    /// public ones (`NODE_EXTRA_CA_CERTS`).
    trusted_cas: TrustedCas,
    /// The proxy Website, API, External Status Page, SSL Certificate and Domain checks go
    /// through (`HTTP_PROXY_URL`, `HTTPS_PROXY_URL`, `NO_PROXY`).
    proxy: ProbeProxy,
    custom_code_timeout: Duration,
    synthetic_timeout: Duration,
    retry_limit: u32,
    snmp_get_chunk_size: usize,
    certificate_revocation_check_enabled: bool,
    browser_runner: BrowserRunnerClient,
    path_monitor: NetworkPathMonitor,
    rdap_base_url: Option<String>,
    rdap_bootstrap_url: Option<String>,
    whois_server: Option<String>,
    resolv_conf_path: PathBuf,
    /// Whom a DNS step without a server asks whether its answer is DNSSEC-validated.
    dnssec_fallback_server: SocketAddr,
    host_resolver: Arc<dyn HostResolver>,
    /// Asked before a failed check is reported: a probe that is itself offline reports
    /// nothing.
    online_check: OnlineCheck,
    /// Each Database monitor's counters at its last check, for the next check's ratios.
    database_counters: CounterHistory,
    /// Targets that rejected `HEAD` with `405` or `501` within the last hour (`HeadRequestRefusals`).
    head_refusals: Arc<HeadRequestRefusals>,
    /// What Ping and IP checks ping with.
    ping_program: PingProgram,
    /// The pings of the network devices that are polled.
    device_pings: DevicePings,
    /// Whether they can ping, or connect to their destination's port 80 instead.
    icmp: IcmpCapability,
    /// What a check of port 25 knows of the probe's way to mail servers.
    smtp_egress: SmtpEgress,
}

impl MonitorExecutor {
    /// Constructs a `MonitorExecutor` configured from `ProbeConfig`.
    pub fn from_config(config: &ProbeConfig) -> Self {
        revocation::cache::caches().set_max_mb(config.crl_cache_max_mb);
        let ssrf_policy = SsrfPolicy::egress(!config.allow_private_network_monitors);
        let registry_policy = SsrfPolicy {
            opaque_errors: ssrf_policy.opaque_errors && config.is_shared_probe(),
            ..ssrf_policy.clone()
        };
        let target_policy = config
            .is_multi_tenant_global_probe()
            .then(|| registry_policy.clone());
        let endpoint = config
            .browser_runner_url
            .as_deref()
            .and_then(|raw| BrowserRunnerEndpoint::parse(raw).ok());
        let online_check = OnlineCheck::new(
            config.billing_enabled,
            config.hold_results_when_offline,
            ssrf_policy.clone(),
        )
        .with_trusted_cas(config.trusted_cas.clone())
        .with_proxy(config.proxy.clone())
        .with_enabled(config.internet_access_check_enabled);
        let private_network_hint = config.private_network_refusal_hint().to_string();
        let ping_program = PingProgram::default();
        Self {
            ssrf_policy,
            target_policy,
            registry_policy,
            private_network_hint: private_network_hint.clone(),
            trusted_cas: config.trusted_cas.clone(),
            proxy: config.proxy.clone(),
            custom_code_timeout: Duration::from_millis(config.custom_code_script_timeout_ms),
            synthetic_timeout: Duration::from_millis(config.synthetic_script_timeout_ms),
            retry_limit: config.monitor_retry_limit,
            snmp_get_chunk_size: config.snmp_get_chunk_size,
            certificate_revocation_check_enabled: config.certificate_revocation_check_enabled,
            browser_runner: BrowserRunnerClient::new(
                endpoint,
                config.synthetic_max_concurrency,
                config.allow_private_network_monitors,
            )
            .with_key(BrowserRunnerKey::from_settings(
                config.browser_runner_key.as_deref(),
                config.browser_runner_key_file.as_deref(),
            ))
            .with_private_network_hint(private_network_hint)
            .with_screenshot_bytes_per_check(config.synthetic_max_screenshot_bytes_per_check)
            .with_runner_concurrency_discovery(true),
            path_monitor: NetworkPathMonitor::new(config.max_concurrent_traceroutes),
            rdap_base_url: None,
            rdap_bootstrap_url: None,
            whois_server: Some(DEFAULT_WHOIS_SERVER.to_string()),
            resolv_conf_path: PathBuf::from(RESOLV_CONF_PATH),
            dnssec_fallback_server: DNSSEC_FALLBACK_SERVER,
            host_resolver: Arc::new(SystemResolver),
            online_check,
            database_counters: CounterHistory::default(),
            head_refusals: Arc::new(HeadRequestRefusals::new()),
            device_pings: DevicePings::new(ping_program.many()),
            ping_program,
            icmp: IcmpCapability::default(),
            smtp_egress: SmtpEgress::default(),
        }
    }

    /// Returns the configured maximum OIDs per SNMP GET PDU (`PROBE_SNMP_GET_CHUNK_SIZE`).
    pub const fn snmp_get_chunk_size(&self) -> usize {
        self.snmp_get_chunk_size
    }

    /// Queries the browser runner's `/healthz` endpoint (if configured) to cap synthetic
    /// concurrency to `min(PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY, runner_concurrency)`.
    pub async fn sync_browser_runner_concurrency(&self) -> Option<usize> {
        self.browser_runner.sync_runner_concurrency().await
    }

    /// How many synthetic checks the probe starts at once.
    pub(crate) fn synthetic_checks_at_once(&self) -> usize {
        self.browser_runner.checks_at_once()
    }

    /// Asks the browser runner how many runs it makes at once, and one that does not answer again
    /// every `interval`: until it does the probe takes no synthetic monitors. Runs until dropped.
    pub async fn watch_browser_runner(&self, interval: Duration) {
        let _ = self.sync_browser_runner_concurrency().await;
        loop {
            tokio::time::sleep(interval).await;
            if !self.playwright_status().0 {
                let _ = self.sync_browser_runner_concurrency().await;
            }
        }
    }

    /// Overrides the synthetic retry delay (used by tests for fast retry verification).
    #[cfg(test)]
    pub(crate) fn with_synthetic_retry_delay(mut self, delay: Duration) -> Self {
        self.browser_runner = self.browser_runner.with_retry_delay(delay);
        self
    }

    /// Finds out whether this probe can ping at all, for its first checks to know. Takes a few
    /// milliseconds, and two and a half seconds at most.
    pub(crate) async fn ping_itself(&self) {
        self.icmp.ping_itself().await;
    }

    /// Decides whether this probe, which has pinged itself, pings its Ping and IP monitors or
    /// connects to their port 80 instead, then checks again every `recheck_interval` while it
    /// does not ping (`Register.reportIfOffline`, `ProbeCapabilityCheck.startPeriodicRecheck`).
    /// Runs until dropped.
    pub fn watch_icmp_capability(
        &self,
        recheck_interval: Duration,
    ) -> impl std::future::Future<Output = ()> + '_ {
        self.icmp.watch(&self.online_check, recheck_interval)
    }

    /// Asks whether this probe reaches the internet as it starts and every `interval` after
    /// (`ProbeEgress.start`). Runs until dropped, or ends at once when that is turned off
    /// (`PROBE_INTERNET_ACCESS_CHECK_ENABLED`).
    pub fn watch_egress(&self, interval: Duration) -> impl std::future::Future<Output = ()> + '_ {
        self.online_check.watch_egress(interval)
    }

    /// What is known of this probe's internet access, once it was asked.
    pub(crate) fn egress_report(&self) -> Option<EgressReport> {
        self.online_check.egress_report()
    }

    /// Whether this probe pings its Ping and IP monitors, or connects to their port 80 instead,
    /// and why (`ProbeCapabilityCheck.getSnapshot`).
    pub(crate) fn icmp_status(&self) -> IcmpStatus {
        self.icmp.status()
    }

    /// Returns whether ICMP fallback (TCP port probe) is currently active.
    pub(crate) fn is_icmp_fallback_active(&self) -> bool {
        self.icmp.is_fallback_active()
    }

    /// Returns the TCP port used when ICMP fallback is active.
    pub(crate) fn icmp_fallback_port(&self) -> u16 {
        self.icmp.fallback_port()
    }

    /// The addresses of `ips` that a check which is not an HTTP one may connect to, IPv4 first
    /// and each once.
    pub(crate) fn filter_approved_ips(&self, ips: &[IpAddr]) -> Vec<IpAddr> {
        let permitted = |ip: IpAddr| {
            self.target_policy
                .as_ref()
                .is_none_or(|policy| is_address_allowed(policy, ip))
        };
        let (ipv4, ipv6): (Vec<IpAddr>, Vec<IpAddr>) = ips
            .iter()
            .copied()
            .filter(|&ip| permitted(ip))
            .partition(IpAddr::is_ipv4);
        let mut out = Vec::with_capacity(ipv4.len() + ipv6.len());
        for ip in ipv4.into_iter().chain(ipv6) {
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
        out
    }

    /// Whether a network device whose poll starts now answers a ping. The devices with an IPv4
    /// address whose polls start together are pinged by one `fping`; one that does not answer
    /// that, and any other, is pinged on its own. Each is tried twice before it is offline.
    pub(crate) async fn check_polled_device(
        &self,
        host: &str,
        approved_ips: &[IpAddr],
        timeout: Duration,
    ) -> DeviceReachabilityCheck {
        let address: Option<Ipv4Addr> =
            PingTarget::new(host).and_then(|target| target.address().parse().ok());
        let may_be_pinged = |address: &Ipv4Addr| {
            let permitted_ips = self.filter_approved_ips(approved_ips);
            !self.icmp.is_fallback_active() && permitted_ips.contains(&IpAddr::V4(*address))
        };
        let reached = match address.filter(may_be_pinged) {
            Some(address) => self.device_pings.reach(address, timeout).await,
            None => Reached::NotPinged,
        };
        let retries = match reached {
            Reached::Answered(check) => return check,
            // That was its first try.
            Reached::Silent => 0,
            Reached::NotPinged => DEVICE_RETRIES,
        };
        let echoes = Echoes::OF_A_POLL;
        let alone =
            self.check_device_reachability_pinned(host, approved_ips, timeout, echoes, retries);
        alone.await.0
    }

    /// Runs a bounded ping check using pre-validated, pinned IP addresses (no unvalidated DNS):
    /// sends `echoes`, and again `retries` times while none of them is answered. A probe that
    /// cannot ping connects to a port once: within `timeout` the system asks again by itself.
    pub(crate) async fn check_device_reachability_pinned(
        &self,
        host: &str,
        approved_ips: &[IpAddr],
        timeout: Duration,
        echoes: Echoes,
        retries: u32,
    ) -> (DeviceReachabilityCheck, Option<PingMonitorResponse>) {
        let Some(target) = PingTarget::new(host) else {
            return (
                DeviceReachabilityCheck {
                    is_online: false,
                    avg_rtt_ms: None,
                    packet_loss_percent: None,
                    failure_cause: Some(format!(
                        "\"{host}\" is not a valid hostname or IP address."
                    )),
                    resolved_host: None,
                    resolved_address: None,
                    packets_sent: None,
                    packets_received: None,
                    ping_fallback: None,
                },
                None,
            );
        };
        let permitted_ips = self.filter_approved_ips(approved_ips);
        let Some(&first_ip) = permitted_ips.first() else {
            return device_reachability_refused(OPAQUE_TARGET_FAILURE.to_string());
        };
        // The address a name was pinned to; `None` for a target that is an address itself.
        let pinned_ip = target
            .address()
            .parse::<IpAddr>()
            .is_err()
            .then_some(first_ip);

        if self.icmp.is_fallback_active() {
            let out = check_port_with_resolver(
                &PinnedHostResolver(permitted_ips),
                target.address(),
                self.icmp.fallback_port(),
                timeout,
                0,
                PortAnswer::ConnectionOrRefusal,
            )
            .await;
            let resolved_address = pinned_ip.map(|ip| ip.to_string());
            let failure =
                (!out.is_online && !out.failure_cause.is_empty()).then_some(out.failure_cause);
            let resolved_host = resolved_address
                .as_ref()
                .map(|_| target.address().to_string());
            // A connection measures nothing of a ping.
            return (
                DeviceReachabilityCheck {
                    is_online: out.is_online,
                    avg_rtt_ms: None,
                    packet_loss_percent: None,
                    failure_cause: failure,
                    resolved_host,
                    resolved_address,
                    packets_sent: None,
                    packets_received: None,
                    ping_fallback: Some(self.icmp.ping_fallback()),
                },
                None,
            );
        }
        let resolver = PinnedHostResolver(permitted_ips);
        let check = PingCheck {
            program: &self.ping_program,
            resolver: Some(&resolver),
            echoes,
            timeout,
            retries,
            monitor_id: None,
            online_check: None,
        };
        match ping(&target, check).await {
            Some(out) => {
                let packets = out.statistics.as_ref();
                let failure =
                    (!out.is_online && !out.failure_cause.is_empty()).then_some(out.failure_cause);
                let resolved_address = pinned_ip.map(|ip| ip.to_string());
                let resolved_host = resolved_address
                    .as_ref()
                    .map(|_| target.address().to_string());
                (
                    DeviceReachabilityCheck {
                        is_online: out.is_online,
                        avg_rtt_ms: packets.and_then(|p| p.avg_round_trip_time_in_ms),
                        packet_loss_percent: packets.map(|p| p.packet_loss_percent),
                        failure_cause: failure,
                        resolved_host,
                        resolved_address,
                        packets_sent: packets.map(|p| p.packets_sent),
                        packets_received: packets.map(|p| p.packets_received),
                        ping_fallback: None,
                    },
                    out.statistics,
                )
            }
            None => (
                DeviceReachabilityCheck {
                    is_online: false,
                    avg_rtt_ms: None,
                    packet_loss_percent: Some(100.0),
                    failure_cause: Some("Ping could not be executed".to_string()),
                    resolved_host: None,
                    resolved_address: None,
                    packets_sent: None,
                    packets_received: None,
                    ping_fallback: None,
                },
                None,
            ),
        }
    }

    /// Traces the network path to `destination`: to the first of the addresses it was approved
    /// with, or, for a name that did not resolve then, by looking it up again under the same
    /// policy. A probe OneUptime hosts leaves out the addresses of its own network on the way.
    pub(crate) async fn trace_network_path_pinned(
        &self,
        destination: &str,
        approved_ips: Option<&[IpAddr]>,
        max_hops: u32,
        timeout: Duration,
    ) -> NetworkPathTrace {
        let route = RouteTo {
            destination,
            max_hops,
            timeout,
            policy: self.target_policy.as_ref(),
        };
        match approved_ips.map(|ips| self.filter_approved_ips(ips)) {
            Some(ips) if ips.is_empty() => {
                path_trace_refused(destination, OPAQUE_TARGET_FAILURE.to_string())
            }
            Some(ips) => self.path_monitor.diagnose_pinned(&ips, route).await,
            None => {
                let resolver = self.target_resolver(None);
                self.path_monitor.diagnose(resolver.as_ref(), route).await
            }
        }
    }

    /// How an SSL Certificate check asks a certificate's issuer whether it has revoked it;
    /// `None` when the probe is set not to ask (`PROBE_CERTIFICATE_REVOCATION_CHECK_ENABLED`).
    fn revocation_egress(&self) -> Option<RevocationEgress> {
        self.certificate_revocation_check_enabled
            .then(|| RevocationEgress {
                ssrf_policy: self.ssrf_policy.clone(),
                private_network_hint: self.private_network_hint.clone(),
                proxy: self.proxy.clone(),
                trusted_cas: self.trusted_cas.clone(),
            })
    }

    /// Returns `(playwrightReady, playwrightError)` from the configured browser runner client.
    pub fn playwright_status(&self) -> (bool, Option<String>) {
        self.browser_runner.playwright_status()
    }

    async fn trace_failed_network_path(
        &self,
        destination: &str,
        approved_ips: Option<&[IpAddr]>,
    ) -> NetworkPathTrace {
        let Some(left) = check_budget::path_trace_timeout() else {
            return path_trace_skipped(destination);
        };
        // It explains a check that has failed, and never takes the place of its result.
        let trace = self.trace_network_path_pinned(
            destination,
            approved_ips,
            MAX_HOPS_AFTER_A_FAILED_CHECK,
            left,
        );
        unreadable::part(trace)
            .await
            .unwrap_or_else(|| path_trace_refused(destination, PATH_NOT_READ.to_string()))
    }

    /// Overrides the traceroute binary used by `NetworkPathMonitor` (in tests).
    #[cfg(test)]
    pub(crate) fn with_traceroute_program(mut self, program: PathBuf) -> Self {
        self.path_monitor = self.path_monitor.with_traceroute_program(program);
        self
    }

    /// Holds every check to `policy` (useful in loopback integration tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.target_policy = Some(policy.clone());
        self.registry_policy = policy.clone();
        self.ssrf_policy = policy;
        self
    }

    /// Points the Domain monitor at another RDAP service (a local fake in tests) and clears
    /// the default internet WHOIS fallback so unit tests never contact `whois.iana.org` unless
    /// they opt in with [`Self::with_whois_server`].
    #[cfg(test)]
    pub(crate) fn with_rdap_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.rdap_base_url = Some(base_url.into());
        self.whois_server = None;
        self
    }

    /// Points the Domain monitor's WHOIS fallback at a local test server (or `None` to disable).
    #[cfg(test)]
    pub(crate) fn with_whois_server(mut self, server: Option<String>) -> Self {
        self.whois_server = server;
        self
    }

    /// Reads the system DNS servers from another resolv.conf (a fixture in tests).
    #[cfg(test)]
    pub(crate) fn with_resolv_conf_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.resolv_conf_path = path.into();
        self
    }

    /// Asks `server` whether a DNS step's answer is DNSSEC-validated when the step names no
    /// server (a local fake in tests).
    #[cfg(test)]
    pub(crate) fn with_dnssec_fallback_server(mut self, server: SocketAddr) -> Self {
        self.dnssec_fallback_server = server;
        self
    }

    /// Looks up the names of DNS and DNSSEC servers with `resolver` (a fake in tests).
    #[cfg(test)]
    pub(crate) fn with_host_resolver(mut self, resolver: impl HostResolver + 'static) -> Self {
        self.host_resolver = Arc::new(resolver);
        self
    }

    /// Asks `check` whether this probe is online (one asking local fakes in tests).
    #[cfg(test)]
    pub(crate) fn with_online_check(mut self, check: OnlineCheck) -> Self {
        self.online_check = check;
        self
    }

    /// Pings with `program` (fake scripts in tests).
    #[cfg(test)]
    pub(crate) fn with_ping_program(mut self, program: PingProgram) -> Self {
        self.device_pings = DevicePings::new(program.many());
        self.ping_program = program;
        self
    }

    /// Learns whether this probe pings from `icmp` (one looking at fakes in tests).
    #[cfg(test)]
    pub(crate) fn with_icmp_capability(mut self, icmp: IcmpCapability) -> Self {
        self.icmp = icmp;
        self
    }

    /// Executes all steps in a monitor wire JSON payload returned by `/monitor/list`
    /// or `/monitor-test/list` and produces one `ProbeMonitorResponse` per step that reports
    /// one.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn execute_monitor_json(
        &self,
        monitor: &Value,
        probe_id: &str,
    ) -> Vec<ProbeMonitorResponse> {
        self.execute_monitor_within(None, monitor, probe_id).await
    }

    /// [`Self::execute_monitor_json`] for a check that must end within `limit`: the step that is
    /// still running then has failed, and the steps after it wait for the next check. Those of a
    /// test, which is made once, have failed too.
    pub(crate) async fn execute_monitor_within(
        &self,
        limit: Option<CheckLimit>,
        monitor: &Value,
        probe_id: &str,
    ) -> Vec<ProbeMonitorResponse> {
        let monitor = MonitorToCheck::of(monitor);
        let monitor_type = monitor.monitor_type;
        let type_attribute = if monitor_type.is_empty() {
            "unknown"
        } else {
            monitor_type
        };
        if monitor.steps.is_empty() {
            metrics::MONITOR_CHECK_COUNT.add(
                1.0,
                &[("monitor.type", type_attribute), ("outcome", "no_step")],
            );
        }

        let is_test = limit.is_some_and(|limit| limit.is_of_a_test());
        let mut results = Vec::with_capacity(monitor.steps.len());
        for step in monitor.steps {
            // The step's time in its check's budget: what is left of it, and at least the
            // step's share, some kept for the traceroute a failed network check may take.
            check_budget::start_step(
                monitor.steps.len(),
                PATH_TRACED_MONITOR_TYPES.contains(&monitor_type),
            );
            let (step, step_id) = step_and_id(step);
            // In a scheduled check, what the step checks: a failure of a public address may
            // be held while a self-hosted probe has lost the internet access it had.
            probe_egress::start_step(|| CheckTarget::of(&monitor.id, monitor_type, step));
            answers_memory::start_step();
            let started = Instant::now();
            let meta = monitor.step(&step_id, probe_id, limit);
            // An error in the code of one check fails that check, and ends no other.
            let checked = unreadable::part(self.execute_step_with_meta(meta, step));
            let what = format!("Monitor {} ({monitor_type}), step {step_id}", monitor.id);
            let checked = unreadable::checking(what, checked);
            let checked = match limit {
                Some(limit) => limit.wait_for_step(checked).await.ok_or(limit),
                None => Ok(checked.await),
            };
            let has_ended = checked.is_ok();
            let result = match checked {
                Ok(checked) => {
                    let outcome = checked.as_ref().map_or("error", outcome_of);
                    record_check(type_attribute, outcome, started.elapsed());
                    checked.unwrap_or_else(|| Some(failed_step(meta, step, CHECK_NOT_READ)))
                }
                Err(limit) => {
                    record_check(type_attribute, "timeout", started.elapsed());
                    self.step_not_ended(meta, step, limit).await
                }
            };
            // A scheduled check says nothing while this probe is itself offline, or when it had no
            // memory for the answer. Whoever waits for a test is told.
            let is_short = answers_memory::is_short();
            if is_short {
                tracing::warn!(
                    "Monitor {} ({monitor_type}): the answer was not read, because the answers to \
                     other checks hold the probe's memory. The monitor is checked again at its \
                     next time.",
                    monitor.id,
                );
            }
            let not_said = if is_short {
                NO_MEMORY_LEFT
            } else {
                PROBE_OFFLINE
            };
            let result = result.filter(|_| !is_short);
            results.extend(result.or_else(|| is_test.then(|| failed_step(meta, step, not_said))));
            if !has_ended && !is_test {
                break;
            }
        }
        results
    }

    /// The result of the step that was still running when its check had to end. Nothing when this
    /// probe is itself offline, as for any other failed check.
    async fn step_not_ended(
        &self,
        meta: StepMeta<'_>,
        step: &Value,
        limit: CheckLimit,
    ) -> Option<ProbeMonitorResponse> {
        let cause = limit.exceeded();
        // Whoever waits for a test reads it at the page.
        if !limit.is_of_a_test() {
            tracing::error!(
                "Monitor {} ({}): {cause} Raise PROBE_MONITOR_CHECK_TIMEOUT_IN_MS if this monitor \
                 legitimately needs longer.",
                meta.monitor_id,
                meta.monitor_type,
            );
        }
        if !self.online_check.can_probe_website_monitors().await {
            return None;
        }
        let mut failed = failed_step(meta, step, &cause);
        failed.is_timeout = Some(true);
        Some(failed)
    }

    async fn execute_step_with_meta(
        &self,
        meta: StepMeta<'_>,
        step: &Value,
    ) -> Option<ProbeMonitorResponse> {
        let mut resp = ProbeMonitorResponse::new(
            meta.project_id,
            meta.monitor_id,
            meta.step_id,
            meta.probe_id,
        );
        resp.monitored_at = Utc::now();
        // Monitor.ts: what the step sets for an attempt's time and the retries after a
        // failed one, else 60 seconds and the probe's PROBE_MONITOR_RETRY_LIMIT.
        let ctx = dispatch::StepExecCtx {
            monitor_type: meta.monitor_type,
            project_id: meta.project_id,
            monitor_id: meta.monitor_id,
            step,
            default_monitor_status_id: meta.default_monitor_status_id,
            totp_secrets: parse_totp_secrets(step.get("totpSecrets")),
            request_timeout: resolve_timeout(step, None, DEFAULT_REQUEST_TIMEOUT_MS),
            retries: resolve_retry_count(step, None, self.retry_limit, self.retry_limit),
            limit: meta.limit,
        };

        match meta.monitor_type {
            "Website" => self.execute_website_step(ctx, &mut resp).await?,
            "API" => self.execute_api_step(ctx, &mut resp).await?,
            "Port" => self.execute_port_step(&ctx, &mut resp).await?,
            "Ping" | "IP" => self.execute_ping_or_ip_step(&ctx, &mut resp).await?,
            "SSL Certificate" => self.execute_ssl_step(&ctx, &mut resp).await?,
            "DNS" => self.execute_dns_step(&ctx, &mut resp).await?,
            "DNSSEC" => self.execute_dnssec_step(&ctx, &mut resp).await?,
            "Domain" => self.execute_domain_step(&ctx, &mut resp).await?,
            "NTP" => self.execute_ntp_step(&ctx, &mut resp).await?,
            "External Status Page" => {
                self.execute_external_status_page_step(&ctx, &mut resp)
                    .await?;
            }
            "SQL Query" => self.execute_sql_query_step(&ctx, &mut resp).await?,
            "Database" => self.execute_database_step(&ctx, &mut resp).await?,
            "Custom JavaScript Code" => self.execute_custom_code_step(ctx, &mut resp).await?,
            "Network Device" | "SNMP" => self.execute_snmp_step(&ctx, &mut resp).await?,
            "Synthetic Monitor" => self.execute_synthetic_step(&ctx, &mut resp).await?,
            // A type the probe does not check (Manual, Incoming Request, Server, ...) gets
            // the bare result, as Monitor.ts gives it: no verdict for its criteria.
            _ => {}
        }
        Some(resp)
    }
}

/// A monitor to check, or to test, as the server hands it out.
struct MonitorToCheck<'a> {
    id: String,
    project_id: String,
    /// Empty for a monitor without a type, which the probe does not check.
    monitor_type: &'a str,
    default_monitor_status_id: Option<String>,
    steps: &'a [Value],
}

impl<'a> MonitorToCheck<'a> {
    fn of(monitor: &'a Value) -> Self {
        let id = monitor.get("_id").or_else(|| monitor.get("id"));
        let default_monitor_status_id = monitor
            .pointer("/monitorSteps/value/defaultMonitorStatusId")
            .or_else(|| monitor.pointer("/monitorSteps/defaultMonitorStatusId"));
        Self {
            id: extract_id(id).unwrap_or_else(|| "unknown-monitor".to_string()),
            project_id: extract_id(monitor.get("projectId"))
                .unwrap_or_else(|| "unknown-project".to_string()),
            monitor_type: monitor
                .get("monitorType")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            default_monitor_status_id: extract_id(default_monitor_status_id),
            steps: steps_of(monitor),
        }
    }

    /// What identifies its step `step_id`.
    fn step<'b>(
        &'b self,
        step_id: &'b str,
        probe_id: &'b str,
        limit: Option<CheckLimit>,
    ) -> StepMeta<'b> {
        StepMeta {
            monitor_type: self.monitor_type,
            project_id: &self.project_id,
            monitor_id: &self.id,
            step_id,
            probe_id,
            default_monitor_status_id: self.default_monitor_status_id.as_deref(),
            limit,
        }
    }
}

/// A step of a monitor without its wrapper, and its id.
fn step_and_id(step: &Value) -> (&Value, String) {
    let step = step.get("value").unwrap_or(step);
    let id = extract_id(step.get("id")).unwrap_or_else(|| "step-0".to_string());
    (step, id)
}

/// What the steps of `monitor` say when none of them could be checked, because of `cause`.
pub(crate) fn not_checked(
    monitor: &Value,
    probe_id: &str,
    cause: &str,
) -> Vec<ProbeMonitorResponse> {
    let monitor = MonitorToCheck::of(monitor);
    let failed = |step| {
        let (step, step_id) = step_and_id(step);
        failed_step(monitor.step(&step_id, probe_id, None), step, cause)
    };
    monitor.steps.iter().map(failed).collect()
}

/// Metadata identifying the monitor step being executed.
#[derive(Clone, Copy)]
struct StepMeta<'a> {
    monitor_type: &'a str,
    project_id: &'a str,
    monitor_id: &'a str,
    step_id: &'a str,
    probe_id: &'a str,
    default_monitor_status_id: Option<&'a str>,
    /// When the check must have ended, for one that must.
    limit: Option<CheckLimit>,
}

/// Why a check that is not an HTTP one does not connect to its target host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetRefusal {
    pub(crate) failure_cause: String,
    /// Whether the failure may be the probe's own: a check of a probe that is itself offline
    /// reports nothing.
    pub(crate) check_probe_online: bool,
    /// Whether looking the name up ran out of time.
    pub(crate) is_timeout: bool,
}

impl TargetRefusal {
    /// The policy does not allow the target: the monitor's settings must change.
    fn not_allowed(failure_cause: String) -> Self {
        Self {
            failure_cause,
            check_probe_online: false,
            is_timeout: false,
        }
    }

    /// The name gave no address this probe may reach. It is one failure for a name that does
    /// not exist, one that was not answered in time and one the policy refuses the address of:
    /// see [`TargetHostCheck::Unreachable`].
    fn unreachable() -> Self {
        Self {
            failure_cause: OPAQUE_TARGET_FAILURE.to_string(),
            check_probe_online: true,
            is_timeout: false,
        }
    }

    /// `name` (what it is, and the name) did not resolve, or not in time.
    fn unresolved(name: &str, timed_out: bool) -> Self {
        Self {
            failure_cause: if timed_out {
                format!("Timed out resolving {name}")
            } else {
                format!("Could not resolve {name}")
            },
            check_probe_online: true,
            is_timeout: timed_out,
        }
    }
}

/// Why the DNSSEC step cannot query its resolvers: the failure cause, `Some(true)`
/// when looking up a resolver's name timed out, and whether a probe-offline check
/// should suppress reporting (`false` for SSRF or invalid-config refusals).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ResolverFailure {
    pub(super) failure_cause: String,
    pub(super) is_timeout: Option<bool>,
    pub(super) check_probe_online: bool,
}

impl MonitorExecutor {
    /// What a check that is not an HTTP one may connect to for `host`, looked up within
    /// `timeout`.
    async fn check_target_host(&self, host: &str, port: u16, timeout: Duration) -> TargetHostCheck {
        let resolver = self.host_resolver.as_ref();
        match &self.target_policy {
            None => look_up_target_host(host, port, resolver, timeout).await,
            Some(policy) => {
                validate_target_host(
                    host,
                    port,
                    policy,
                    Some(&self.private_network_hint),
                    MONITOR_TARGET_LABEL,
                    resolver,
                    timeout,
                )
                .await
            }
        }
    }

    /// [`Self::check_target_host`], a second later again for a name without an address to use,
    /// `retries` times, as a check that looks its target up on every attempt does: one failed
    /// lookup is not to be an incident.
    async fn check_target_host_with_retries(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
        retries: u32,
    ) -> TargetHostCheck {
        let mut attempt_number = 1;
        loop {
            let timeout = cap_attempt_timeout(timeout, Duration::ZERO);
            let outcome = self.check_target_host(host, port, timeout).await;
            let has_no_address = matches!(
                outcome,
                TargetHostCheck::Unresolved { .. } | TargetHostCheck::Unreachable
            );
            if !has_no_address || !can_retry(attempt_number, retries) {
                return outcome;
            }
            attempt_number += 1;
            tokio::time::sleep(RETRY_PAUSE).await;
        }
    }

    /// Checks the target `host` of a check that looks it up on each of its `retries` + 1
    /// attempts, before the first of them. `Ok(None)` is a name that did not resolve: the check
    /// goes on, through [`Self::target_resolver`], and says why it could not look it up.
    pub(crate) async fn validate_monitor_target_host(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
        retries: u32,
    ) -> Result<Option<Vec<IpAddr>>, TargetRefusal> {
        // Without opaque errors the check itself makes the retries.
        let is_opaque = matches!(&self.target_policy, Some(policy) if policy.opaque_errors);
        let retries = if is_opaque { retries } else { 0 };
        match self
            .check_target_host_with_retries(host, port, timeout, retries)
            .await
        {
            TargetHostCheck::Allowed(ips) => Ok(Some(ips)),
            TargetHostCheck::Unresolved { .. } => Ok(None),
            TargetHostCheck::Refused(reason) => Err(TargetRefusal::not_allowed(reason)),
            TargetHostCheck::Unreachable => Err(TargetRefusal::unreachable()),
        }
    }

    /// The addresses the policy lets a check reach `host` at, for a check that connects to an
    /// address it is handed: handed a name, it would look it up itself, and connect to whatever
    /// address it got.
    pub(crate) async fn resolve_monitor_target_host(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
        retries: u32,
    ) -> Result<Vec<IpAddr>, TargetRefusal> {
        match self
            .check_target_host_with_retries(host, port, timeout, retries)
            .await
        {
            TargetHostCheck::Allowed(ips) => Ok(ips),
            TargetHostCheck::Unresolved { timed_out } => {
                Err(TargetRefusal::unresolved(&format!("'{host}'"), timed_out))
            }
            TargetHostCheck::Refused(reason) => Err(TargetRefusal::not_allowed(reason)),
            TargetHostCheck::Unreachable => Err(TargetRefusal::unreachable()),
        }
    }

    /// Looks up the name of a target for the check that connects to it: the addresses it was
    /// approved with, whatever the name resolves to by now, or, for a name that did not resolve
    /// then (and for a domain's own nameservers, which the domain's owner chooses), a lookup held
    /// to the same policy.
    pub(crate) fn target_resolver(&self, approved_ips: Option<&[IpAddr]>) -> Arc<dyn HostResolver> {
        match (approved_ips, &self.target_policy) {
            (Some(ips), _) => Arc::new(PinnedHostResolver(ips.to_vec())),
            (None, None) => Arc::clone(&self.host_resolver),
            (None, Some(policy)) => Arc::new(GuardedHostResolver {
                resolver: Arc::clone(&self.host_resolver),
                policy: policy.clone(),
                private_network_hint: self.private_network_hint.clone(),
            }),
        }
    }

    /// The address to query a configured server at (`role` says what it is, in a failure): an
    /// IP address, or a host name looked up within `timeout`, the check's, and again on each of
    /// its `retries`.
    async fn resolve_server_addr(
        &self,
        role: &str,
        host: &str,
        port: u16,
        timeout: Duration,
        retries: u32,
    ) -> Result<SocketAddr, TargetRefusal> {
        let unresolved =
            |timed_out| TargetRefusal::unresolved(&format!("{role} '{host}'"), timed_out);
        let look_up = self.check_target_host_with_retries(host, port, timeout, retries);
        match look_up.await {
            TargetHostCheck::Allowed(ips) => ips
                .first()
                .map(|&ip| SocketAddr::new(ip, port))
                .ok_or_else(|| unresolved(false)),
            TargetHostCheck::Unresolved { timed_out } => Err(unresolved(timed_out)),
            TargetHostCheck::Refused(reason) => Err(TargetRefusal::not_allowed(reason)),
            TargetHostCheck::Unreachable => Err(TargetRefusal::unreachable()),
        }
    }

    /// Whether a Website or API check's outcome is to be reported: a request that never got
    /// an answer only once the probe found itself online, unless it ran out of time or its
    /// target cannot be used as configured (`WebsiteMonitor.ping`, `ApiMonitor.ping`).
    async fn is_reportable(&self, out: &website_api::HttpMonitorOutcome) -> bool {
        !out.verifies_probe_is_online() || self.online_check.can_probe_website_monitors().await
    }

    /// Resolves the DNSSEC step's resolvers. An entry is an IP address or hostname
    /// queried on port 53, or an `IP:port` / `[IPv6]:port` socket address.
    async fn resolve_dnssec_resolvers(
        &self,
        cfg: &Value,
        timeout: Duration,
        retries: u32,
    ) -> Result<Vec<SocketAddr>, ResolverFailure> {
        let mut resolvers = Vec::new();
        for entry in dnssec_resolver_entries(cfg) {
            let role = "DNSSEC resolver";
            let addr = match entry.parse::<SocketAddr>() {
                Ok(addr) => self
                    .resolve_server_addr(
                        role,
                        &addr.ip().to_string(),
                        addr.port(),
                        timeout,
                        retries,
                    )
                    .await
                    .map_err(|refusal| ResolverFailure {
                        failure_cause: refusal.failure_cause,
                        is_timeout: Some(refusal.is_timeout),
                        check_probe_online: refusal.check_probe_online,
                    })?,
                Err(_) if is_resolver_host(entry) => self
                    .resolve_server_addr(role, entry, DNS_PORT, timeout, retries)
                    .await
                    .map_err(|refusal| ResolverFailure {
                        failure_cause: refusal.failure_cause,
                        is_timeout: refusal.is_timeout.then_some(true),
                        check_probe_online: refusal.check_probe_online,
                    })?,
                Err(_) => {
                    return Err(ResolverFailure {
                        failure_cause: format!("Invalid resolver: {entry}"),
                        is_timeout: None,
                        check_probe_online: false,
                    });
                }
            };
            resolvers.push(addr);
        }
        Ok(resolvers)
    }
}

/// Whether a DNSSEC resolver entry is an IP address or a host name, as the TS probe's
/// `DnssecMonitorUtil.isValidHostnameOrIP` accepts them.
fn is_resolver_host(entry: &str) -> bool {
    let is_alphanumeric = |c: char| c.is_ascii_alphanumeric();
    entry.parse::<IpAddr>().is_ok()
        || (entry.len() <= 253
            && entry.starts_with(is_alphanumeric)
            && entry.ends_with(is_alphanumeric)
            && entry
                .chars()
                .all(|c| is_alphanumeric(c) || c == '-' || c == '.'))
}

/// The DNSSEC step's non-empty `resolvers` strings, or the defaults when it lists
/// none (as `MonitorStepDnssecMonitorUtil.fromJSON` normalizes them).
fn dnssec_resolver_entries(cfg: &Value) -> Vec<&str> {
    let configured: Vec<&str> = cfg
        .get("resolvers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|entry| !entry.is_empty())
        .collect();
    if configured.is_empty() {
        DEFAULT_DNSSEC_RESOLVERS.to_vec()
    } else {
        configured
    }
}

fn apply_http_outcome(resp: &mut ProbeMonitorResponse, out: website_api::HttpMonitorOutcome) {
    resp.is_online = Some(out.is_online);
    resp.is_timeout = Some(out.is_timeout);
    // Report response time only when an HTTP answer arrived (including 4xx/5xx); unanswered
    // checks omit responseTimeInMs while keeping per-attempt timings in probe_attempts (#21662).
    resp.response_time_in_ms = out.response_code.map(|_| out.response_time_in_ms);
    resp.response_code = out.response_code;
    resp.response_headers = if out.response_headers.is_empty() {
        None
    } else {
        Some(out.response_headers)
    };
    resp.response_body = out.response_body.map(Value::String);
    resp.http_timings = out.http_timings;
    resp.failure_cause = if out.is_timeout {
        probe_timeout_failure_cause(out.total_attempts)
    } else {
        out.failure_cause
    };
    resp.request_failed_details = out.request_failed_details;
    resp.probe_attempts = Some(out.probe_attempts);
    resp.total_attempts = Some(out.total_attempts);
}

/// Computes whether a Website step should be probed with `HEAD` first
/// (`MonitorUtil.isHeadRequest`): prefers the server's precomputed `useHeadRequest` hint,
/// respects non-GET `requestType`, inspects inline `monitorCriteria` (including
/// `expectsErrorStatus` for Test Monitor runs), and defaults to `true` when neither hint
/// nor criteria are present.
fn is_website_head_request(step: &Value, default_monitor_status_id: Option<&str>) -> bool {
    if let Some(hint) = step.get("useHeadRequest").and_then(Value::as_bool) {
        return hint;
    }
    if let Some(req_type) = step.get("requestType").and_then(Value::as_str) {
        if req_type.eq_ignore_ascii_case("HEAD") {
            return true;
        }
        if !req_type.eq_ignore_ascii_case("GET") {
            return false;
        }
    }
    if let Some(criteria) = criteria_array(step) {
        for instance in criteria {
            let inner = instance.get("value").unwrap_or(instance);
            let filters = inner
                .get("filters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            let recovery_filters = inner
                .get("recoveryFilters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten();
            for filter in filters.chain(recovery_filters) {
                if matches!(
                    filter.get("checkOn").and_then(Value::as_str),
                    Some("Response Body" | "JavaScript Expression")
                ) {
                    return false;
                }
            }
        }
        return !retry_hints_of(step, default_monitor_status_id).expects_error_status();
    }
    true
}

/// Applies Website/API step TLS, redirect, and revocation options onto `cfg`
/// (`Monitor.ts` + `HttpMonitorRequest.ts`).
fn apply_step_http_options(
    cfg: &mut HttpMonitorRequestConfig,
    step: &Value,
    check_certificate_revocation: bool,
) {
    if step
        .get("doNotFollowRedirects")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        cfg.follow_redirects = false;
    }
    cfg.allow_self_signed_certificates = step
        .get("allowSelfSignedCertificates")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    cfg.tls_client_certificate = step
        .get("tlsClientCertificate")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    cfg.tls_client_key = step
        .get("tlsClientKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    cfg.tls_client_key_passphrase = step
        .get("tlsClientKeyPassphrase")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    cfg.check_certificate_revocation = check_certificate_revocation;
}

fn parse_healthy_error_status_codes(value: Option<&Value>) -> Option<Vec<StatusCodeRange>> {
    let arr = value?.as_array()?;
    let mut ranges = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(code) = item.as_u64().and_then(|c| u16::try_from(c).ok()) {
            ranges.push(StatusCodeRange {
                min: code,
                max: code,
            });
        } else if let Some(pair) = item.as_array() {
            // Wire format from `ou-monitor/src/retry_hints.rs`: `[min, max]` tuples (e.g. `[401, 401]`).
            if pair.len() == 2 {
                let min = pair[0].as_u64().and_then(|c| u16::try_from(c).ok());
                let max = pair[1].as_u64().and_then(|c| u16::try_from(c).ok());
                if let (Some(min), Some(max)) = (min, max) {
                    if min <= max {
                        ranges.push(StatusCodeRange { min, max });
                    }
                }
            }
        } else if let Some(obj) = item.as_object() {
            let min = obj
                .get("min")
                .or_else(|| obj.get("start"))
                .and_then(Value::as_u64)
                .and_then(|c| u16::try_from(c).ok());
            let max = obj
                .get("max")
                .or_else(|| obj.get("end"))
                .and_then(Value::as_u64)
                .and_then(|c| u16::try_from(c).ok());
            if let (Some(min), Some(max)) = (min, max) {
                if min <= max {
                    ranges.push(StatusCodeRange { min, max });
                }
            }
        }
    }
    Some(ranges)
}

/// The steps of a monitor as OneUptime hands it out.
fn steps_of(monitor: &Value) -> &[Value] {
    monitor
        .pointer("/monitorSteps/value/monitorStepsInstanceArray")
        .or_else(|| monitor.pointer("/monitorSteps/monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The values of the secrets that OneUptime filled into the steps of `monitor`: it names them
/// beside each step, for the probe to keep them out of its logs.
pub(crate) fn secret_values_in(monitor: &Value) -> Vec<String> {
    steps_of(monitor)
        .iter()
        .filter_map(|step| step.get("value").unwrap_or(step).get("secretValuesToHide"))
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn extract_id(val: Option<&Value>) -> Option<String> {
    let v = val?;
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(m) => m
            .get("value")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        _ => None,
    }
}

fn extract_wrapped_str(val: Option<&Value>) -> Option<String> {
    extract_id(val)
}

fn extract_port(val: Option<&Value>) -> Option<u16> {
    let v = val?;
    match v {
        Value::Number(n) => n.as_u64().and_then(|x| u16::try_from(x).ok()),
        Value::Object(m) => m
            .get("value")
            .and_then(|x| {
                x.as_u64()
                    .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
            })
            .and_then(|x| u16::try_from(x).ok()),
        _ => None,
    }
}

/// Extracts HTTP request headers from a monitor step JSON object, converting strings,
/// numbers, and booleans to text as Node's axios does (#21665).
fn extract_request_headers(val: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(map) = val.and_then(Value::as_object) {
        for (k, v) in map {
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            out.insert(k.clone(), text);
        }
    }
    out
}

fn parse_totp_secrets(val: Option<&Value>) -> BTreeMap<String, TotpSecretSpec> {
    let mut out = BTreeMap::new();
    if let Some(map) = val.and_then(Value::as_object) {
        for (k, v) in map {
            if let Ok(spec) = serde_json::from_value::<TotpSecretSpec>(v.clone()) {
                out.insert(k.clone(), spec);
            } else if let Some(raw_secret) = v.as_str() {
                out.insert(
                    k.clone(),
                    TotpSecretSpec {
                        secret: raw_secret.to_string(),
                        algorithm: TotpAlgorithm::Sha1,
                        digits: 6,
                        period: 30,
                    },
                );
            }
        }
    }
    out
}

/// A Ping or IP step's destination as reported, and the host it pings
/// (`MonitorStep.fromJSON`, `PingMonitor.getPingTarget`): a URL's host, a host name's or an
/// address's value as written. `None` for a destination of no such type.
fn ping_destination(value: Option<&Value>) -> Option<(TaggedDestination, String)> {
    let value = value?;
    let text = value.get("value").and_then(Value::as_str)?.to_string();
    match value.get("_type").and_then(Value::as_str)? {
        "URL" => {
            let host = url::Url::parse(text.trim())
                .ok()
                .and_then(|url| url.host_str().map(ToString::to_string))
                .unwrap_or_default();
            Some((TaggedDestination::Url(text), host))
        }
        "Hostname" => Some((TaggedDestination::Hostname(text.clone()), text)),
        "IP" => Some((TaggedDestination::Ip(text.clone()), text)),
        _ => None,
    }
}

fn destination_for_host(host: &str) -> TaggedDestination {
    if host.parse::<IpAddr>().is_ok() {
        TaggedDestination::Ip(host.to_string())
    } else {
        TaggedDestination::Hostname(host.to_string())
    }
}

/// Where an NTP step's request goes, as the TS `NtpMonitor.getTarget` works it out from the
/// step's destination and port: a port written into the destination
/// (`ntp.example.com:1123`, `[2001:db8::1]:1123`, a URL's) wins, then the step's port, then
/// 123. IPv6 brackets are URL syntax and are dropped; a bare IPv6 address keeps its colons.
fn ntp_target(destination: &str, step_port: Option<u16>) -> (String, u16) {
    let destination = destination.trim();
    let (host, written_port) = if let Some(url) = destination
        .contains("://")
        .then(|| url::Url::parse(destination).ok())
        .flatten()
    {
        let host = url.host_str().unwrap_or_default();
        (
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .to_string(),
            url.port(),
        )
    } else if let Some((ip, rest)) = destination
        .strip_prefix('[')
        .and_then(|bracketed| bracketed.split_once(']'))
    {
        (
            ip.to_string(),
            rest.strip_prefix(':').and_then(|p| p.parse().ok()),
        )
    } else {
        match destination.split_once(':') {
            Some((host, port)) if !port.contains(':') => (host.to_string(), port.parse().ok()),
            _ => (destination.to_string(), None),
        }
    };
    let port = [written_port, step_port]
        .into_iter()
        .flatten()
        .find(|port| *port > 0)
        .unwrap_or(123);
    (host, port)
}

/// Refused reachability verdict when a target host violates `SsrfPolicy`.
fn device_reachability_refused(
    failure_cause: String,
) -> (DeviceReachabilityCheck, Option<PingMonitorResponse>) {
    (
        DeviceReachabilityCheck {
            is_online: false,
            avg_rtt_ms: None,
            packet_loss_percent: Some(100.0),
            failure_cause: Some(failure_cause.clone()),
            resolved_host: None,
            resolved_address: None,
            packets_sent: Some(0),
            packets_received: Some(0),
            ping_fallback: None,
        },
        Some(PingMonitorResponse {
            packets_sent: 0,
            packets_received: 0,
            packet_loss_percent: 100.0,
            min_round_trip_time_in_ms: None,
            avg_round_trip_time_in_ms: None,
            max_round_trip_time_in_ms: None,
            jitter_in_ms: None,
            is_reachable: Some(false),
            failure_cause: Some(failure_cause),
        }),
    )
}

/// Refused path trace when a destination violates `SsrfPolicy` or has no approved IP.
fn path_trace_refused(destination: &str, reason: String) -> NetworkPathTrace {
    NetworkPathTrace {
        dns_lookup: None,
        trace_route: Some(TraceRoute {
            hops: Vec::new(),
            destination_address: destination.to_string(),
            destination_host_name: None,
            is_complete: false,
            total_hops: 0,
            failed_hop: None,
            failure_message: Some(reason),
        }),
        timestamp: Utc::now(),
    }
}

/// The path trace of a step whose check used the time its budget has (`Monitor.ts`).
fn path_trace_skipped(destination: &str) -> NetworkPathTrace {
    NetworkPathTrace {
        dns_lookup: None,
        trace_route: Some(TraceRoute {
            hops: Vec::new(),
            destination_address: destination.to_string(),
            destination_host_name: None,
            is_complete: false,
            total_hops: 0,
            failed_hop: None,
            failure_message: Some(
                "Network path trace skipped: the check used the time it has within the \
                 monitor's interval. Lower the step's timeout or retries to leave time for it."
                    .to_string(),
            ),
        }),
        timestamp: Utc::now(),
    }
}

/// The step's lookup method (`DomainMonitorUtil.getLookupMethod`): the one it names, else
/// `Auto`.
fn domain_lookup_method(cfg: &Value) -> DomainLookupMethod {
    cfg.get("lookupMethod")
        .and_then(|method| serde_json::from_value(method.clone()).ok())
        .unwrap_or(DomainLookupMethod::Auto)
}

/// Parses a Port step's `monitorDestination` and `monitorDestinationPort` (`PortMonitor.ts`):
/// extracts embedded `:port` from URLs, `[ipv6]:port`, or `host:port` (embedded port wins),
/// and strips URL brackets around IPv6 addresses (`[2001:db8::1]` -> `2001:db8::1`).
fn port_target(destination: &str, step_port: Option<u16>) -> (String, Option<u16>) {
    let dest = destination.trim();
    let (host, written_port) = if dest.contains("://") {
        if let Ok(url) = url::Url::parse(dest) {
            let h = strip_ipv6_brackets(url.host_str().unwrap_or_default()).to_string();
            (h, url.port())
        } else {
            (strip_ipv6_brackets(dest).to_string(), None)
        }
    } else if let Some((bracketed, rest)) = dest.strip_prefix('[').and_then(|s| s.split_once(']')) {
        let port = rest.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        (bracketed.to_string(), port)
    } else if dest.parse::<IpAddr>().is_ok() {
        // Bare IPv4 or bare IPv6 (multiple colons) with no port.
        (dest.to_string(), None)
    } else if let Some((h, p)) = dest.rsplit_once(':') {
        if !h.contains(':') {
            if let Ok(port) = p.parse::<u16>() {
                (h.to_string(), Some(port))
            } else {
                (dest.to_string(), None)
            }
        } else {
            (dest.to_string(), None)
        }
    } else {
        (dest.to_string(), None)
    };
    let port = [written_port, step_port]
        .into_iter()
        .flatten()
        .find(|p| *p > 0);
    (host, port)
}

fn parse_host_port(dest: &str, default_port: u16) -> (String, u16) {
    let dest = dest.trim();
    if dest.contains("://") {
        if let Ok(url) = url::Url::parse(dest) {
            if let Some(host) = url.host_str() {
                // Only honor an explicit port in the URL so `http://example.com` for an SSL
                // check still defaults to `default_port` (443) rather than 80 (#21667).
                let port = url.port().unwrap_or(default_port);
                return (strip_ipv6_brackets(host).to_string(), port);
            }
        }
    }
    if let Some((bracketed, rest)) = dest.strip_prefix('[').and_then(|s| s.split_once(']')) {
        let port = rest
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return (bracketed.to_string(), port);
    }
    // Bare IPv6 literal (`2001:db8::1`) has colons that are NOT a host:port separator.
    if dest.parse::<IpAddr>().is_ok() {
        return (dest.to_string(), default_port);
    }
    if let Some((h, p)) = dest.rsplit_once(':') {
        if !h.contains(':') {
            if let Ok(port) = p.parse::<u16>() {
                return (h.to_string(), port);
            }
        }
    }
    (dest.to_string(), default_port)
}

/// The result of a step whose check failed for `cause` without coming to an end of its own: a
/// failed check, as the TS probe reported one that threw (`getStepThrewResult`). A monitor that
/// kept its status while none of its checks came to an end would look healthy. The criteria of a
/// script ask for its error, so it has one.
fn failed_step(meta: StepMeta<'_>, step: &Value, cause: &str) -> ProbeMonitorResponse {
    let mut response = ProbeMonitorResponse::new(
        meta.project_id,
        meta.monitor_id,
        meta.step_id,
        meta.probe_id,
    );
    response.is_online = Some(false);
    response.failure_cause = cause.to_string();
    match meta.monitor_type {
        "Custom JavaScript Code" => {
            let failed = script_without_result(cause.to_string());
            response.custom_code_monitor_response = Some(failed);
        }
        "Synthetic Monitor" => {
            let failed = SyntheticRuns::of_step(step).all_failed(cause);
            response.synthetic_monitor_response = Some(failed);
        }
        _ => {}
    }
    response
}

/// What came of a step's check, as the TS probe's `MonitorUtil.probeMonitorStep` counts it:
/// `skipped` when it reports nothing, else `timeout`, `offline` or `online` (a step that says
/// neither online nor offline, such as a synthetic one's, is `online`). One that the probe's own
/// code failed in is an `error`.
fn outcome_of(response: &Option<ProbeMonitorResponse>) -> &'static str {
    match response {
        None => "skipped",
        Some(response) if response.is_timeout == Some(true) => "timeout",
        Some(response) if response.is_online == Some(false) => "offline",
        Some(_) => "online",
    }
}

/// Where a server may send a check on to: to the hosts that the check could name itself.
#[async_trait]
impl Hosts for MonitorExecutor {
    async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        let timeout = Duration::from_millis(LOOKUP_REQUEST_TIMEOUT_MS);
        let found = self.resolve_monitor_target_host(host, port, timeout, 0);
        let found = found.await.map_err(|refusal| refusal.failure_cause)?;
        Ok(self.filter_approved_ips(&found))
    }
}

/// Counts a step's check and how long it took.
fn record_check(monitor_type: &str, outcome: &str, took: Duration) {
    let attributes = [("monitor.type", monitor_type), ("outcome", outcome)];
    metrics::MONITOR_CHECK_COUNT.add(1.0, &attributes);
    metrics::MONITOR_CHECK_DURATION.record(took.as_secs_f64() * 1000.0, &attributes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::probe_egress::ReferenceSitesVerdict;
    use crate::network_device::{
        poll_network_device, run_network_device_diagnostic, DevicePollConfig,
    };
    use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
    use crate::test_support::{
        dns_reply, fake_ping, joined, loopback_ssrf_policy, saturated_listener, serve,
        write_script, FakeDns, FakeResolver, TestCa, DNS_FLAG_AD, PING_ANSWERED, PING_UNANSWERED,
    };
    use crate::wire::PingFallbackCause;
    use axum::body::Bytes;
    use axum::extract::RawQuery;
    use axum::http::{HeaderMap, Method as AxumMethod};
    use axum::routing::{any, get, post};
    use axum::{Json, Router};
    use ou_config::EnvSource;
    use ou_http_kit::AllowlistEntry;
    use ou_runtime::shared_memory::SharedMemory;
    use parking_lot::Mutex;
    use rustls::crypto::aws_lc_rs;
    use rustls::ServerConfig;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use serde_json::json;
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::{TcpListener, UdpSocket};
    use tokio_rustls::TlsAcceptor;

    mod device_pings;
    mod directories;
    mod older_servers;
    mod private_networks;
    mod time_servers;
    mod unreadable_answers;
    mod words_of_failures;

    impl MonitorExecutor {
        /// Executes a single monitor step and populates the exact `ProbeMonitorResponse`, or
        /// reports nothing (`None`) when the check failed because this probe itself is offline.
        async fn execute_step(
            &self,
            monitor_type: &str,
            project_id: &str,
            monitor_id: &str,
            step_id: &str,
            probe_id: &str,
            step: &Value,
        ) -> Option<ProbeMonitorResponse> {
            self.execute_step_with_meta(
                StepMeta {
                    monitor_type,
                    project_id,
                    monitor_id,
                    step_id,
                    probe_id,
                    default_monitor_status_id: None,
                    limit: None,
                },
                step,
            )
            .await
        }
    }

    type TestResult = Result<(), crate::test_support::BoxError>;

    /// #14534: the CRLs the probe keeps are held to `PROBE_CRL_CACHE_MAX_MB`.
    #[tokio::test]
    async fn the_crls_kept_are_held_to_the_megabytes_the_probe_is_set_to(
    ) -> Result<(), crate::test_support::BoxError> {
        executor_with(&[("PROBE_CRL_CACHE_MAX_MB", "256")])?;
        assert_eq!(revocation::cache::caches().max_mb(), 256);
        Ok(())
    }

    /// An executor with fast, retry-free checks that may reach loopback fakes.
    fn executor_with(
        extra_env: &[(&str, &str)],
    ) -> Result<MonitorExecutor, crate::test_support::BoxError> {
        let mut env = vec![
            ("ONEUPTIME_URL", "http://127.0.0.1:3002"),
            ("PROBE_ID", "probe-exec"),
            ("PROBE_KEY", "a-valid-random-key-for-executor"),
            ("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS", "5000"),
            ("PROBE_MONITOR_RETRY_LIMIT", "0"),
        ];
        env.extend_from_slice(extra_env);
        let cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env), None)?;
        Ok(MonitorExecutor::from_config(&cfg).with_ssrf_policy(loopback_ssrf_policy()))
    }

    fn executor() -> Result<MonitorExecutor, crate::test_support::BoxError> {
        executor_with(&[])
    }

    async fn run_step(
        exec: &MonitorExecutor,
        monitor_type: &str,
        step: Value,
    ) -> Result<ProbeMonitorResponse, crate::test_support::BoxError> {
        Ok(
            Box::pin(exec.execute_step(
                monitor_type,
                "proj-1",
                "mon-1",
                "step-1",
                "probe-1",
                &step,
            ))
            .await
            .ok_or("the check reported nothing")?,
        )
    }

    /// Echoes `queries` DNS queries back as NOERROR responses without answers.
    async fn answer_dns(socket: UdpSocket, queries: usize) -> std::io::Result<()> {
        let mut buf = [0u8; 512];
        for _ in 0..queries {
            let (n, peer) = socket.recv_from(&mut buf).await?;
            let mut reply = buf[..n].to_vec();
            reply[2..4].copy_from_slice(&[0x81, 0x80]);
            socket.send_to(&reply, peer).await?;
        }
        Ok(())
    }

    async fn start_dns(queries: usize) -> std::io::Result<SocketAddr> {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = socket.local_addr()?;
        tokio::spawn(answer_dns(socket, queries));
        Ok(addr)
    }

    /// Answers one NTP request as a synchronized stratum-2 server.
    async fn answer_ntp(socket: UdpSocket) -> std::io::Result<()> {
        let mut request = [0u8; 48];
        let (_, peer) = socket.recv_from(&mut request).await?;
        let mut reply = [0u8; 48];
        reply[0] = (4 << 3) | 4;
        reply[1] = 2;
        reply[24..32].copy_from_slice(&request[40..48]);
        let now = network::NtpPacket::unix_ms_to_ntp_timestamp(Utc::now().timestamp_millis());
        reply[32..40].copy_from_slice(&now);
        reply[40..48].copy_from_slice(&now);
        socket.send_to(&reply, peer).await?;
        Ok(())
    }

    /// Serves one TLS handshake with a fresh self-signed certificate for 127.0.0.1;
    /// the task ends once the client has finished or abandoned the handshake.
    async fn start_self_signed_tls() -> Result<
        (SocketAddr, tokio::task::JoinHandle<std::io::Result<()>>),
        crate::test_support::BoxError,
    > {
        let dir = tempfile::tempdir()?;
        let (key_path, cert_path) = (dir.path().join("key.pem"), dir.path().join("cert.der"));
        let out = std::process::Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-days",
                "1",
            ])
            .args([
                "-subj",
                "/CN=probe-test",
                "-addext",
                "subjectAltName=IP:127.0.0.1",
                "-outform",
                "DER",
            ])
            .arg("-keyout")
            .arg(&key_path)
            .arg("-out")
            .arg(&cert_path)
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let key_b64: String = std::fs::read_to_string(&key_path)?
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .collect();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            key_b64,
        )?));
        let cert = CertificateDer::from(std::fs::read(&cert_path)?);
        let tls = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(accept_one_tls(listener, TlsAcceptor::from(Arc::new(tls))));
        Ok((addr, server))
    }

    async fn accept_one_tls(listener: TcpListener, acceptor: TlsAcceptor) -> std::io::Result<()> {
        let (stream, _) = listener.accept().await?;
        if acceptor.accept(stream).await.is_err() {
            // Strict pass rejected the self-signed certificate; serve the lenient second pass.
            let (stream2, _) = listener.accept().await?;
            let _ = acceptor.accept(stream2).await;
        }
        Ok(())
    }

    /// Echoes the request's method, headers and body as JSON.
    async fn echo_request(method: AxumMethod, headers: HeaderMap, body: Bytes) -> Json<Value> {
        let headers: BTreeMap<String, String> = headers
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        Json(json!({
            "method": method.as_str(),
            "headers": headers,
            "body": String::from_utf8_lossy(&body),
        }))
    }

    async fn start_http_target() -> std::io::Result<SocketAddr> {
        serve(
            Router::new()
                .route("/ping", get(|| async { Json(json!({ "ok": true })) }))
                .route("/echo", any(echo_request)),
        )
        .await
    }

    #[tokio::test]
    async fn monitor_json_steps_carry_their_wire_ids() -> TestResult {
        let addr = start_http_target().await?;
        let monitor = json!({
            "_id": { "_type": "ObjectID", "value": "mon-web" },
            "projectId": { "_type": "ObjectID", "value": "proj-web" },
            "monitorType": "Website",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "step-web",
                    "monitorDestination": { "_type": "URL", "value": format!("http://{addr}/ping") }
                }
            }] } }
        });
        let results = Box::pin(executor()?.execute_monitor_json(&monitor, "probe-1")).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].monitor_id.as_str(), "mon-web");
        assert_eq!(results[0].project_id.as_str(), "proj-web");
        assert_eq!(results[0].monitor_step_id.as_str(), "step-web");
        assert_eq!(results[0].is_online, Some(true));
        assert_eq!(results[0].response_code, Some(200));
        // The check is counted and timed, by its monitor type and outcome.
        let online = [("monitor.type", "Website"), ("outcome", "online")];
        assert_eq!(metrics::MONITOR_CHECK_COUNT.sum_of(&online), 1.0);
        assert_eq!(metrics::MONITOR_CHECK_DURATION.count_of(&online), 1);
        Ok(())
    }

    #[tokio::test]
    async fn each_check_is_counted_by_its_outcome_and_a_monitor_without_steps_as_no_step(
    ) -> TestResult {
        let exec = executor()?;
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let offline = json!({
            "_id": "mon-port",
            "monitorType": "Port",
            "monitorSteps": { "monitorStepsInstanceArray": [{
                "monitorDestination": { "_type": "Hostname", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": closed },
                "timeout": 1000,
                "retryCount": 0
            }] }
        });
        let results = Box::pin(exec.execute_monitor_json(&offline, "probe-1")).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].is_online, Some(false));
        let attributes = [("monitor.type", "Port"), ("outcome", "offline")];
        assert_eq!(metrics::MONITOR_CHECK_COUNT.sum_of(&attributes), 1.0);
        assert_eq!(metrics::MONITOR_CHECK_DURATION.count_of(&attributes), 1);

        let no_steps = Box::pin(exec.execute_monitor_json(&json!({ "_id": "m" }), "probe-1")).await;
        assert!(no_steps.is_empty());
        let no_step = [("monitor.type", "unknown"), ("outcome", "no_step")];
        assert_eq!(metrics::MONITOR_CHECK_COUNT.sum_of(&no_step), 1.0);
        // A monitor without steps is counted, never timed.
        assert_eq!(metrics::MONITOR_CHECK_DURATION.count_of(&no_step), 0);
        Ok(())
    }

    #[tokio::test]
    async fn monitor_json_without_ids_uses_placeholders() -> TestResult {
        let exec = executor()?;
        let plain = json!({
            "id": "mon-plain",
            "monitorType": "Custom JavaScript Code",
            "monitorSteps": { "monitorStepsInstanceArray": [{ "customCode": "return 1;" }] }
        });
        let results = Box::pin(exec.execute_monitor_json(&plain, "probe-1")).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].monitor_id.as_str(), "mon-plain");
        assert_eq!(results[0].project_id.as_str(), "unknown-project");
        assert_eq!(results[0].monitor_step_id.as_str(), "step-0");
        assert_eq!(results[0].is_online, Some(true));

        let numeric_id = json!({
            "_id": 42,
            "monitorType": "Manual",
            "monitorSteps": { "monitorStepsInstanceArray": [{}] }
        });
        let results = Box::pin(exec.execute_monitor_json(&numeric_id, "probe-1")).await;
        assert_eq!(results[0].monitor_id.as_str(), "unknown-monitor");

        let no_steps = Box::pin(exec.execute_monitor_json(&json!({ "_id": "m" }), "probe-1")).await;
        assert!(no_steps.is_empty());

        // A monitor without a type is not checked: its step gets the bare result.
        let untyped = json!({
            "_id": "m",
            "monitorSteps": { "monitorStepsInstanceArray": [{ "monitorDestination": "http://127.0.0.1:1/" }] }
        });
        let results = Box::pin(exec.execute_monitor_json(&untyped, "probe-1")).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].is_online, None);
        assert_eq!(results[0].monitor_destination, None);
        Ok(())
    }

    #[tokio::test]
    async fn website_step_checks_the_destination_with_get_or_head() -> TestResult {
        let addr = start_http_target().await?;
        let exec = executor()?;
        for request_type in ["GET", "HEAD"] {
            let res = run_step(
                &exec,
                "Website",
                json!({
                    "monitorDestination": { "_type": "URL", "value": format!("http://{addr}/ping") },
                    "requestType": request_type
                }),
            )
            .await?;
            assert_eq!(res.is_online, Some(true), "{request_type}");
            assert_eq!(res.response_code, Some(200), "{request_type}");
            assert!(res.response_headers.is_some(), "{request_type}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_request_that_gets_no_response_reports_no_headers() -> TestResult {
        let res = run_step(
            &executor()?,
            "Website",
            json!({ "monitorDestination": "http://127.0.0.1:1/" }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.response_code, None);
        assert_eq!(res.response_headers, None);
        assert!(!res.failure_cause.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_step_sets_its_own_attempt_time_and_retries() -> TestResult {
        // A server that takes connections and never answers them.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let silent = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                held.push(listener.accept().await);
            }
        });
        let started = std::time::Instant::now();
        let res = run_step(
            &executor()?,
            "Website",
            json!({
                "monitorDestination": format!("http://{addr}/"),
                "requestTimeoutInMs": 200,
                "retryCount": 1,
            }),
        )
        .await?;
        silent.abort();
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(res.total_attempts, Some(2));
        // Two attempts of 200 ms, not of the 60 s a step without a timeout waits.
        assert!(started.elapsed() < Duration::from_secs(10));
        Ok(())
    }

    #[tokio::test]
    async fn api_step_sends_the_configured_method_headers_and_json_body() -> TestResult {
        let addr = start_http_target().await?;
        let res = run_step(
            &executor()?,
            "API",
            json!({
                "monitorDestination": { "_type": "URL", "value": format!("http://{addr}/echo") },
                "requestType": "PUT",
                "requestHeaders": { "x-test": "1", "x-number": 5, "x-null": null, "x-otp": "{{monitorSecrets.OTP}}" },
                "requestBody": { "a": 1 },
                "totpSecrets": { "OTP": "JBSWY3DPEHPK3PXP" }
            }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        let echoed = answered(&res).ok_or("missing body")?;
        assert_eq!(echoed["method"], json!("PUT"));
        assert_eq!(echoed["headers"]["x-test"], json!("1"));
        assert_eq!(echoed["headers"]["x-number"], json!("5"));
        assert_eq!(echoed["headers"]["x-null"], Value::Null);
        // The generated TOTP code reached the server and is redacted from the result.
        assert_eq!(echoed["headers"]["x-otp"], json!("******"));
        assert_eq!(echoed["body"], json!(r#"{"a":1}"#));
        Ok(())
    }

    /// Whatever form a body is sent in, its fields are in the order they are written in, for a
    /// check and for the test of a monitor before it is saved (#20664).
    #[tokio::test]
    async fn a_body_is_sent_in_the_order_it_is_written_in() -> TestResult {
        let received: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = Arc::clone(&received);
        let take = move |body: String| async move {
            log.lock().push(body);
        };
        let address = serve(Router::new().route("/", post(take))).await?;
        let kinds = [
            "application/json",
            "application/x-www-form-urlencoded",
            "multipart/form-data",
        ];
        let steps = kinds.map(|kind| {
            json!({
                "id": kind,
                "monitorDestination": format!("http://{address}/"),
                "requestType": "POST",
                "requestHeaders": { "Content-Type": kind },
                "requestBody": r#"{ "user": "a", "action": "b", "home": { "zone": 1, "area": 2 } }"#,
            })
        });
        let monitor = json!({
            "_id": "mon-1",
            "monitorType": "API",
            "monitorSteps": { "monitorStepsInstanceArray": steps }
        });
        let exec = executor()?;
        let time = Duration::from_secs(30);
        for limit in [CheckLimit::starting_now(time), CheckLimit::of_a_test(time)] {
            Box::pin(exec.execute_monitor_within(Some(limit), &monitor, "probe-1")).await;
            let sent = std::mem::take(&mut *received.lock());
            assert_eq!(sent.len(), kinds.len(), "{sent:?}");
            for (kind, sent) in kinds.iter().zip(sent) {
                let places = ["user", "action", "zone", "area"].map(|name| sent.find(name));
                assert!(
                    places.iter().all(Option::is_some) && places.is_sorted(),
                    "{kind}: {sent}"
                );
            }
        }
        Ok(())
    }

    /// The JSON a check reports it was answered with.
    fn answered(res: &ProbeMonitorResponse) -> Option<Value> {
        serde_json::from_str(res.response_body.as_ref()?.as_str()?).ok()
    }

    /// People paste a piece of the answer they know into "Contains": an API's JSON is reported
    /// with its fields in the order of the answer (#17101) and with its numbers, however long
    /// (#20705), and a website's page as it came.
    #[tokio::test]
    async fn an_answer_is_reported_in_its_own_order() -> TestResult {
        let health = r#"{"status":"ok","version":"2.1","checks":{"redis":{"up":true,"ms":3},"db":{"up":false,"ms":900}}}"#;
        let spaced = r#"{ "b" : 1.0, "a" : [ "\ud83d" ] }"#;
        let long = r#"{ "id": 12345678901234567890, "of": [ 3.141592653589793238, 7 ] }"#;
        let app = Router::new()
            .route("/health", get(move || async move { health }))
            .route("/spaced", get(move || async move { spaced }))
            .route("/long", get(move || async move { long }))
            .route("/text", get(|| async { "\u{feff}one \"line\"\nand two" }))
            .route("/empty", get(|| async { "" }));
        let base = format!("http://{}", serve(app).await?);
        let exec = executor()?;
        for (kind, path, reported) in [
            ("API", "/health", Some(health)),
            ("API", "/spaced", Some("{\"b\":1,\"a\":[\"\u{fffd}\"]}")),
            (
                "API",
                "/long",
                Some(r#"{"id":12345678901234567890,"of":[3.141592653589793238,7]}"#),
            ),
            ("API", "/text", Some("one \"line\"\nand two")),
            ("API", "/empty", Some(r#"{"data":""}"#)),
            ("Website", "/spaced", Some(spaced)),
            ("Website", "/empty", Some("")),
        ] {
            let step = json!({
                "monitorDestination": format!("{base}{path}"),
                "requestType": "GET",
                "useHeadRequest": false,
            });
            let res = run_step(&exec, kind, step).await?;
            assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
            let body = res.response_body.as_ref().and_then(Value::as_str);
            assert_eq!(body, reported, "{kind} {path}");
        }
        // Asked for its headers alone, a page is not reported as an empty one (#17505).
        let step = json!({
            "monitorDestination": format!("{base}/spaced"),
            "requestType": "GET",
            "useHeadRequest": true,
        });
        let res = run_step(&exec, "Website", step).await?;
        assert_eq!((res.response_code, res.response_body), (Some(200), None));
        Ok(())
    }

    /// What an API answers with is reported as a text whatever it is: a server of before the
    /// migration can judge nothing else, and "Not Contains" is met by an answer of nothing (#17128).
    #[tokio::test]
    async fn an_api_s_answer_is_reported_as_a_text_whatever_it_is() -> TestResult {
        let echo = |RawQuery(answer): RawQuery| async move { answer.unwrap_or_default() };
        let address = serve(Router::new().route("/", get(echo))).await?;
        let exec = executor()?;
        for (answer, reported) in [
            ("", r#"{"data":""}"#),
            ("0", "0"),
            ("42", "42"),
            ("true", "true"),
            ("null", "null"),
            ("healthy", "healthy"),
        ] {
            let step = json!({ "monitorDestination": format!("http://{address}/?{answer}") });
            let res = run_step(&exec, "API", step).await?;
            assert_eq!(res.response_body, Some(json!(reported)), "{answer}");
        }
        // Without an answer there is none to report.
        let refused = json!({ "monitorDestination": "http://127.0.0.1:1/" });
        assert_eq!(run_step(&exec, "API", refused).await?.response_body, None);
        Ok(())
    }

    #[tokio::test]
    async fn api_step_sends_text_or_no_body() -> TestResult {
        let addr = start_http_target().await?;
        let exec = executor()?;
        // `requestBodyFormat: "Text"` sends raw text with text/plain;charset=UTF-8.
        let text_res = run_step(
            &exec,
            "API",
            json!({
                "monitorDestination": format!("http://{addr}/echo"),
                "requestType": "POST",
                "requestBodyFormat": "Text",
                "requestBody": "plain text"
            }),
        )
        .await?;
        let text_echoed = answered(&text_res).ok_or("missing body")?;
        assert_eq!(text_echoed["method"], json!("POST"));
        assert_eq!(text_echoed["body"], json!("plain text"));
        assert_eq!(
            text_echoed["headers"]["content-type"],
            json!("text/plain;charset=UTF-8")
        );

        // Non-JSON string under default JSON format fails fast without sending.
        let invalid_json = run_step(
            &exec,
            "API",
            json!({
                "monitorDestination": format!("http://{addr}/echo"),
                "requestType": "POST",
                "requestBody": "plain text"
            }),
        )
        .await?;
        assert_eq!(invalid_json.is_online, Some(false));
        assert!(invalid_json.failure_cause.contains("not valid JSON"));

        // Empty / null body sends no body and carries Node's default JSON Content-Type.
        for body in [json!(""), Value::Null] {
            let res = run_step(
                &exec,
                "API",
                json!({
                    "monitorDestination": format!("http://{addr}/echo"),
                    "requestType": "POST",
                    "requestBody": body
                }),
            )
            .await?;
            let echoed = answered(&res).ok_or("missing body")?;
            assert_eq!(echoed["method"], json!("POST"));
            assert_eq!(echoed["body"], json!(""));
            assert_eq!(
                echoed["headers"]["content-type"],
                json!("application/json;charset=UTF-8")
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn port_step_reports_open_ports_and_traces_closed_ones() -> TestResult {
        let addr = start_http_target().await?;
        let exec = executor()?;
        let open = run_step(
            &exec,
            "Port",
            json!({
                "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": addr.port() }
            }),
        )
        .await?;
        assert_eq!(open.is_online, Some(true));
        assert_eq!(open.monitor_destination_port, Some(TaggedPort(addr.port())));
        assert!(open.network_path_trace.is_none());

        let closed = run_step(
            &exec,
            "Port",
            json!({
                "monitorDestination": { "_type": "Hostname", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": "1" }
            }),
        )
        .await?;
        assert_eq!(closed.is_online, Some(false));
        assert!(closed.network_path_trace.is_some());
        Ok(())
    }

    /// An online check whose rounds all fail: its site, and port 80 of it, refuse.
    fn offline_check() -> std::io::Result<OnlineCheck> {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        Ok(OnlineCheck::asking(vec![format!("http://{closed}/")])
            .connecting(vec![("127.0.0.1".to_string(), closed.port())]))
    }

    #[tokio::test]
    async fn a_port_step_without_time_left_for_a_trace_says_so() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let step = json!({
            "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
            "monitorDestinationPort": { "_type": "Port", "value": closed.port() }
        });
        let exec = executor()?;
        let res =
            check_budget::run(Some(Duration::from_secs(1)), run_step(&exec, "Port", step)).await?;
        assert_eq!(res.is_online, Some(false));
        let trace = res
            .network_path_trace
            .and_then(|trace| trace.trace_route)
            .ok_or("missing trace")?;
        assert_eq!(trace.destination_address, "127.0.0.1");
        assert!(!trace.is_complete && trace.hops.is_empty());
        assert_eq!(
            trace.failure_message.as_deref(),
            Some(
                "Network path trace skipped: the check used the time it has within the \
                 monitor's interval. Lower the step's timeout or retries to leave time for it."
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_attempt_waits_no_longer_than_its_check_has_left() -> TestResult {
        let silent = TcpListener::bind("127.0.0.1:0").await?;
        let step = json!({
            "monitorDestination": format!("http://{}/", silent.local_addr()?),
            "requestTimeoutInMs": 60000,
        });
        let exec = executor()?;
        let started = std::time::Instant::now();
        let checked = check_budget::run(
            Some(Duration::from_millis(1_500)),
            run_step(&exec, "Website", step),
        );
        let res = tokio::time::timeout(Duration::from_secs(20), checked).await??;
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(true));
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_cannot_connect_anywhere_reports_no_port_result() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let step = json!({
            "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
            "monitorDestinationPort": { "_type": "Port", "value": closed.port() }
        });
        let exec = executor()?.with_online_check(offline_check()?);
        let reported =
            Box::pin(exec.execute_step("Port", "proj-1", "mon-1", "step-1", "probe-1", &step))
                .await;
        assert!(reported.is_none());

        // The port round connects: the closed port is reported.
        let open = TcpListener::bind("127.0.0.1:0").await?;
        let online = OnlineCheck::asking(Vec::new())
            .connecting(vec![("127.0.0.1".to_string(), open.local_addr()?.port())]);
        let res = run_step(&executor()?.with_online_check(online), "Port", step).await?;
        assert_eq!(res.is_online, Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn only_a_probe_that_cannot_ping_asks_whether_port_25_is_blocked() -> TestResult {
        let exec = executor()?;
        assert!(exec.smtp_egress_of(25).is_none());
        let icmp = IcmpCapability::looking_at(Vec::new());
        icmp.decide_at_start(&OnlineCheck::new(false, true, SsrfPolicy::default()))
            .await;
        let exec = exec.with_icmp_capability(icmp.clone());
        assert!(exec.smtp_egress_of(25).is_some());
        assert!(exec.smtp_egress_of(587).is_none());
        // Nor does one that was told to ask nothing on the internet.
        let exec = executor_with(&[("PROBE_INTERNET_ACCESS_CHECK_ENABLED", "false")])?
            .with_icmp_capability(icmp);
        assert!(exec.is_icmp_fallback_active());
        assert!(exec.smtp_egress_of(25).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_does_not_check_its_internet_access_asks_no_reference_site() -> TestResult
    {
        // On OneUptime's cloud every failed check asks the sites, a self-hosted probe asks them
        // as it starts: neither does with the check turned off.
        for billing in ["false", "true"] {
            let exec = executor_with(&[
                ("BILLING_ENABLED", billing),
                ("PROBE_INTERNET_ACCESS_CHECK_ENABLED", "false"),
            ])?;
            assert!(!exec.online_check.is_enabled());
            let watch = exec.watch_egress(Duration::from_secs(600));
            tokio::time::timeout(Duration::from_secs(1), watch).await?;
            assert!(exec.egress_report().is_none());
            assert_eq!(exec.online_check.check_website_references().await, None);
        }
        assert!(executor()?.online_check.is_enabled());
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_fallback_of_a_probe_that_cannot_connect_anywhere_reports_nothing() -> TestResult
    {
        let (silent, _queued) = saturated_listener().await?;
        let port = silent.local_addr()?.port();
        let icmp = IcmpCapability::looking_at(Vec::new()).with_fallback_port(port);
        icmp.decide_at_start(&OnlineCheck::new(false, true, SsrfPolicy::default()))
            .await;
        let exec = executor()?
            .with_icmp_capability(icmp)
            .with_online_check(offline_check()?);
        let step = json!({
            "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
            "requestTimeoutInMs": 200, "retryCount": 0,
        });
        let reported =
            Box::pin(exec.execute_step("Ping", "proj-1", "mon-1", "step-1", "probe-1", &step))
                .await;
        assert!(reported.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_is_offline_reports_no_website_or_api_result() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let step = json!({ "monitorDestination": format!("http://{closed}/") });
        let exec = executor()?.with_online_check(offline_check()?);
        for monitor_type in ["Website", "API"] {
            let reported = Box::pin(exec.execute_step(
                monitor_type,
                "proj-1",
                "mon-1",
                "step-1",
                "probe-1",
                &step,
            ))
            .await;
            assert!(reported.is_none(), "{monitor_type}");
        }
        // A target that cannot be used as configured is reported as it is.
        let res = run_step(
            &exec,
            "Website",
            json!({ "monitorDestination": "ftp://127.0.0.1/" }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        // So is a request that ran out of time.
        let silent = TcpListener::bind("127.0.0.1:0").await?;
        let res = run_step(
            &exec,
            "API",
            json!({
                "monitorDestination": format!("http://{}/", silent.local_addr()?),
                "requestTimeoutInMs": 200,
            }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(true));
        Ok(())
    }

    /// An executor whose pings run the fake `ping` and `ping6` in `dir`.
    fn pinging_executor(
        dir: &std::path::Path,
    ) -> Result<MonitorExecutor, crate::test_support::BoxError> {
        Ok(executor()?.with_ping_program(PingProgram::in_dir(dir, Duration::from_secs(5))))
    }

    #[tokio::test]
    async fn a_ping_step_pings_its_destination_as_the_step_says() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", PING_ANSWERED, 0)?;
        fake_ping(dir.path(), "ping6", PING_ANSWERED, 0)?;
        let exec = pinging_executor(dir.path())?
            .with_host_resolver(FakeResolver::answering(&[[93, 184, 216, 34].into()]));
        for (destination, reported) in [
            (
                json!({ "_type": "IP", "value": "127.0.0.1" }),
                TaggedDestination::Ip("127.0.0.1".into()),
            ),
            (
                json!({ "_type": "Hostname", "value": "probe.example" }),
                TaggedDestination::Hostname("probe.example".into()),
            ),
            (
                json!({ "_type": "URL", "value": "https://[::1]:8443/health" }),
                TaggedDestination::Url("https://[::1]:8443/health".into()),
            ),
        ] {
            let step = json!({
                "monitorDestination": destination,
                "requestTimeoutInMs": 2500,
                "retryCount": 2,
            });
            let res = run_step(&exec, "IP", step).await?;
            assert_eq!(res.monitor_destination, Some(reported));
            assert_eq!(res.is_online, Some(true));
            assert_eq!(res.is_timeout, Some(false));
            assert_eq!(res.response_time_in_ms, Some(1.0));
            assert_eq!(res.total_attempts, Some(1));
            assert_eq!(res.probe_attempts.map(|attempts| attempts.len()), Some(1));
            assert!(res
                .ping_response
                .is_some_and(|stats| stats.packets_received == 5));
            assert!(res.ping_fallback.is_none());
        }
        // Each reply waited for as long as the step says, in whole seconds; a name's address is
        // the one the probe looked up and may connect to (#16882).
        #[cfg(target_os = "linux")]
        let (expected_v4, expected_v6) = (
            "-n -W 3 -c 5 -s 56 -i 0.2 -- 127.0.0.1 LANG=C\n-n -W 3 -c 5 -s 56 -i 0.2 -- 93.184.216.34 LANG=C\n",
            "-n -W 3 -c 5 -s 56 -i 0.2 -- ::1 LANG=C\n",
        );
        #[cfg(not(target_os = "linux"))]
        let (expected_v4, expected_v6) = (
            "-n -W 3 -c 5 -s 56 -i 0.2 127.0.0.1 LANG=C\n-n -W 3 -c 5 -s 56 -i 0.2 93.184.216.34 LANG=C\n",
            "-n -W 3 -c 5 -s 56 -i 0.2 ::1 LANG=C\n",
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ping.args"))?,
            expected_v4
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ping6.args"))?,
            expected_v6
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_step_without_a_destination_pings_nothing() -> TestResult {
        let dir = tempfile::tempdir()?;
        let exec = pinging_executor(dir.path())?;
        for step in [
            json!({}),
            json!({ "monitorDestination": "127.0.0.1" }),
            json!({ "monitorDestination": { "_type": "Port", "value": "80" } }),
            json!({ "monitorDestination": { "_type": "IP", "value": 1 } }),
        ] {
            let res = run_step(&exec, "Ping", step).await?;
            assert_eq!(res.is_online, None);
            assert_eq!(res.failure_cause, "");
            assert_eq!(res.monitor_destination, None);
        }
        for value in [" ", "https:// /"] {
            let step = json!({ "monitorDestination": { "_type": "URL", "value": value } });
            let res = run_step(&exec, "Ping", step).await?;
            assert_eq!(res.is_online, Some(false));
            assert_eq!(res.failure_cause, "Ping target has no hostname");
            assert_eq!(res.monitor_destination, None);
        }
        assert!(!dir.path().join("ping.args").exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_step_tries_a_silent_host_as_often_as_the_step_says() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", PING_UNANSWERED, 1)?;
        let step = json!({
            "monitorDestination": { "_type": "IP", "value": "192.0.2.1" },
            "retryCount": 1,
        });
        let exec = pinging_executor(dir.path())?;
        for monitor_type in ["Ping", "IP"] {
            let res = run_step(&exec, monitor_type, step.clone()).await?;
            assert_eq!(res.is_online, Some(false));
            assert_eq!(res.is_timeout, Some(true));
            assert_eq!(
                res.failure_cause,
                "Error: Unable to reach host 192.0.2.1. No ICMP echo reply from 192.0.2.1 (5 sent) Monitor ID: mon-1"
            );
            assert_eq!(res.total_attempts, Some(2));
            let packets = json!(res.ping_response);
            let lost_all = json!({
                "packetsSent": 5, "packetsReceived": 0, "packetLossPercent": 100.0,
            });
            assert_eq!(packets, lost_all, "{monitor_type}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_ping_step_of_a_probe_that_cannot_ping_connects_to_port_80() -> TestResult {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let icmp = IcmpCapability::looking_at(Vec::new()).with_fallback_port(port);
        // A self-hosted probe reaches the sites it needs, so it falls back.
        icmp.decide_at_start(&OnlineCheck::new(false, true, SsrfPolicy::default()))
            .await;
        let exec = executor()?.with_icmp_capability(icmp);
        let step = json!({
            "monitorDestination": { "_type": "Hostname", "value": "127.0.0.1" },
            "retryCount": 2,
        });
        let res = run_step(&exec, "Ping", step).await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.total_attempts, Some(1));
        assert!(res.port_timings.is_some());
        assert!(res.ping_response.is_none());
        let fallback = res.ping_fallback.ok_or("no pingFallback")?;
        assert_eq!(fallback.port, port);
        assert_eq!(fallback.cause, PingFallbackCause::NoIcmpOnProbe);
        assert!(fallback
            .reason
            .starts_with("ICMP ping binary (/bin/ping) was not found."));

        // A host that refuses the connection is up (#17751).
        drop(listener);
        let step = json!({
            "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
            "requestTimeoutInMs": 200, "retryCount": 1,
        });
        let res = run_step(&exec, "IP", step.clone()).await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        assert_eq!(res.total_attempts, Some(1));
        assert!(res.response_time_in_ms.is_some());
        assert!(res.request_failed_details.is_none() && res.network_path_trace.is_none());
        assert!(res.ping_fallback.is_some());

        // Of one that is silent the server hears that it was not pinged, and why it is silent.
        let (silent, _queued) = saturated_listener().await?;
        let port = silent.local_addr()?.port();
        let icmp = IcmpCapability::looking_at(Vec::new()).with_fallback_port(port);
        icmp.decide_at_start(&OnlineCheck::new(false, true, SsrfPolicy::default()))
            .await;
        let exec = executor()?.with_icmp_capability(icmp);
        let res = run_step(&exec, "IP", step).await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(res.total_attempts, Some(2));
        assert!(res.request_failed_details.is_some());
        assert!(res.ping_fallback.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn the_executor_learns_whether_it_can_ping_and_keeps_watching() -> TestResult {
        let exec = executor()?.with_icmp_capability(IcmpCapability::looking_at(Vec::new()));
        // One that cannot ping connects to port 80 before it has asked anybody else.
        exec.ping_itself().await;
        assert!(exec.icmp.is_fallback_active());
        // Watching never ends: it is stopped once the probe has decided.
        let watched = tokio::time::timeout(
            Duration::from_millis(500),
            exec.watch_icmp_capability(Duration::from_secs(600)),
        )
        .await;
        assert!(watched.is_err());
        assert!(exec.icmp.is_fallback_active());
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_cannot_ping_the_reference_sites_reports_no_ping_result() -> TestResult {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", PING_UNANSWERED, 1)?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let exec = executor()?
            .with_ping_program(program.clone())
            .with_online_check(
                OnlineCheck::asking(Vec::new()).pinging(vec!["192.0.2.9".into()], program),
            );
        let monitor = json!({
            "_id": "mon-ping",
            "monitorType": "Ping",
            "monitorSteps": { "monitorStepsInstanceArray": [
                { "value": { "id": "step-ping", "retryCount": 0, "monitorDestination": { "_type": "IP", "value": "192.0.2.1" } } },
            ] },
        });
        let results = Box::pin(exec.execute_monitor_json(&monitor, "probe-1")).await;
        assert!(results.is_empty());
        Ok(())
    }

    /// Each check over TLS, run by an executor whose probe trusts `trusted_ca_file`
    /// (`NODE_EXTRA_CA_CERTS`, unset when `None`), against a server of `ca`'s: whether each
    /// was online, by monitor type.
    async fn checks_over_tls(
        ca: &crate::test_support::TestCa,
        trusted_ca_file: Option<&str>,
    ) -> Result<Vec<(&'static str, Option<bool>)>, crate::test_support::BoxError> {
        let answer = r#"{"ldhName":"example.com"}"#;
        let (addr, server) = crate::test_support::serve_https(ca, answer).await?;
        let env: Vec<(&str, &str)> = trusted_ca_file
            .map(|file| ("NODE_EXTRA_CA_CERTS", file))
            .into_iter()
            .collect();
        let exec = executor_with(&env)?.with_rdap_base_url(format!("https://{addr}/domain/"));
        let url = format!("https://{addr}/");
        let mut online = Vec::new();
        for (monitor_type, step) in [
            ("Website", json!({ "monitorDestination": url })),
            ("API", json!({ "monitorDestination": url })),
            ("SSL Certificate", json!({ "monitorDestination": url })),
            (
                "Custom JavaScript Code",
                json!({ "customCode": format!("const r = await axios.get('{url}'); return r.status;") }),
            ),
            (
                "Domain",
                json!({ "domainMonitor": { "domainName": "example.com" } }),
            ),
        ] {
            let res = run_step(&exec, monitor_type, step).await?;
            let is_online = match monitor_type {
                // An SSL check is online when it reached the server; whether the certificate is
                // trusted is its validity.
                "SSL Certificate" => res.ssl_response.and_then(|ssl| ssl.is_valid_certificate),
                _ => res.is_online,
            };
            online.push((monitor_type, is_online));
        }
        server.abort();
        Ok(online)
    }

    #[tokio::test]
    async fn checks_over_tls_trust_the_certificate_authorities_of_node_extra_ca_certs() -> TestResult
    {
        let ca = crate::test_support::TestCa::new()?;
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("trusted.pem");
        std::fs::write(&file, ca.pem())?;
        let file = file.display().to_string();
        let every = |online: Option<bool>| -> Vec<(&'static str, Option<bool>)> {
            [
                "Website",
                "API",
                "SSL Certificate",
                "Custom JavaScript Code",
                "Domain",
            ]
            .into_iter()
            .map(|monitor_type| (monitor_type, online))
            .collect()
        };
        // Trusted through NODE_EXTRA_CA_CERTS, as the Node probe trusted it.
        assert_eq!(checks_over_tls(&ca, Some(&file)).await?, every(Some(true)));
        // Not trusted without it.
        assert_eq!(checks_over_tls(&ca, None).await?, every(Some(false)));
        Ok(())
    }

    #[tokio::test]
    async fn a_script_may_answer_with_a_chain_of_promises() -> TestResult {
        let ca = crate::test_support::TestCa::new()?;
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("trusted.pem");
        std::fs::write(&file, ca.pem())?;
        let file = file.display().to_string();
        let (server, task) = crate::test_support::serve_https(&ca, "{}").await?;
        let exec = executor_with(&[("NODE_EXTRA_CA_CERTS", file.as_str())])?;
        let run = async |script: String| {
            run_step(
                &exec,
                "Custom JavaScript Code",
                json!({ "customCode": script }),
            )
            .await
        };
        // The answer comes after the script's last line.
        let res = run(format!(
            "return axios.get('https://{server}/')
               .then(answer => {{ console.log('answered'); return answer.status; }})
               .then(status => ({{ data: status === 200 ? 'up' : 'down' }}))
               .catch(error => ({{ data: 'failed: ' + error.message }}));"
        ))
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        let answer = res.custom_code_monitor_response.ok_or("no answer")?;
        assert_eq!(answer.script_error, None);
        assert_eq!(answer.log_messages, ["answered"]);
        assert_eq!(answer.result.map(|result| json!(result)), Some(json!("up")));
        task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn checks_go_through_the_proxy_where_the_node_probe_s_went() -> TestResult {
        let ca = crate::test_support::TestCa::new()?;
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("trusted.pem");
        std::fs::write(&file, ca.pem())?;
        let file = file.display().to_string();
        let answer = r#"{"ldhName":"example.com"}"#;
        let (server, task) = crate::test_support::serve_https(&ca, answer).await?;
        let proxy = FakeProxy::start(server, ProxyAnswer::Opens, None).await?;
        let port = server.port();
        let exec = executor_with(&[
            ("NODE_EXTRA_CA_CERTS", file.as_str()),
            ("HTTPS_PROXY_URL", proxy.url.as_str()),
        ])?
        .with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: ["localhost", "127.0.0.1/32", "::1/128"]
                .into_iter()
                .flat_map(ou_http_kit::AllowlistEntry::parse)
                .collect(),
            ..SsrfPolicy::default()
        })
        .with_rdap_base_url(format!("https://localhost:{port}/domain/"));
        let url = format!("https://localhost:{port}/");
        for (monitor_type, step) in [
            ("Website", json!({ "monitorDestination": url })),
            ("API", json!({ "monitorDestination": url })),
            ("SSL Certificate", json!({ "monitorDestination": url })),
            (
                "Custom JavaScript Code",
                json!({ "customCode": format!("const r = await axios.get('{url}'); return r.status;") }),
            ),
            (
                "Domain",
                json!({ "domainMonitor": { "domainName": "example.com" } }),
            ),
        ] {
            let res = run_step(&exec, monitor_type, step).await?;
            assert_eq!(
                (monitor_type, res.is_online),
                (monitor_type, Some(true)),
                "{}",
                res.failure_cause
            );
        }

        // Website, API, SSL Certificate, and Domain (RDAP) checks all tunnel to the SSRF-approved
        // pinned address (preventing DNS-rebinding SSRF via outbound proxies); Custom Code checks
        // go directly, as on the Node probe.
        let address = tokio::net::lookup_host(("localhost", port))
            .await?
            .next()
            .ok_or("localhost resolves to nothing")?;
        let connects: Vec<String> = proxy
            .requests()
            .iter()
            .map(|head| head.lines().next().unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            connects,
            [
                format!("CONNECT {address} HTTP/1.1"),
                format!("CONNECT {address} HTTP/1.1"),
                format!("CONNECT {address} HTTP/1.1"),
                format!("CONNECT {address} HTTP/1.1"),
            ]
        );
        task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn ssl_step_inspects_the_served_certificate() -> TestResult {
        let (addr, server) = start_self_signed_tls().await?;
        let res = run_step(
            &executor()?,
            "SSL Certificate",
            json!({ "monitorDestination": format!("https://127.0.0.1:{}", addr.port()) }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        let ssl = res.ssl_response.ok_or("missing SSL response")?;
        assert_eq!(ssl.is_self_signed, Some(true));
        assert_eq!(ssl.is_valid_certificate, Some(false));
        // Why the certificate is not valid is the step's failure cause.
        assert_eq!(
            Some(res.failure_cause.as_str()),
            ssl.certificate_validation_error.as_deref()
        );
        assert_eq!(res.failure_cause, "Self Signed Certificate.");
        assert_eq!(res.is_timeout, None);
        assert!(res.response_time_in_ms.is_some());
        assert_eq!(res.total_attempts, Some(1));
        assert_eq!(ssl.is_online, Some(true));
        assert_eq!(ssl.failure_cause, Some(res.failure_cause));
        assert_eq!(ssl.total_attempts, Some(1));
        joined(server).await??;
        Ok(())
    }

    #[tokio::test]
    async fn ssl_step_tries_an_unreachable_server_again_a_second_later() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let started = std::time::Instant::now();
        let res = run_step(
            &executor()?,
            "SSL Certificate",
            json!({ "monitorDestination": format!("https://{closed}"), "retryCount": 1 }),
        )
        .await?;
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.failure_cause, "Connection Refused.");
        assert_eq!(res.response_time_in_ms, None);
        assert_eq!(res.total_attempts, Some(2));
        let attempts = res.probe_attempts.ok_or("missing attempts")?;
        assert!(attempts.iter().map(|a| a.attempt_number).eq([1, 2]));
        assert!(attempts
            .iter()
            .all(|a| !a.is_online && a.failure_cause.as_ref() == Some(&res.failure_cause)));
        // No certificate was seen: none that is valid, nor one signed by itself.
        let ssl = res.ssl_response.ok_or("missing SSL response")?;
        assert_eq!(ssl.is_valid_certificate, Some(false));
        assert_eq!(ssl.is_self_signed, Some(false));
        assert_eq!(ssl.certificate_validation_error.as_deref(), Some(""));
        assert_eq!(ssl.certificate_validation_error_code.as_deref(), Some(""));
        assert_eq!(ssl.common_name, None);
        // The answer tells of the check too, as the server's own API gives it to people (#17153).
        assert_eq!(ssl.is_online, Some(false));
        assert_eq!(ssl.is_timeout, Some(false));
        assert_eq!(ssl.failure_cause.as_ref(), Some(&res.failure_cause));
        assert_eq!(ssl.total_attempts, Some(2));
        assert_eq!(ssl.probe_attempts, Some(attempts));
        Ok(())
    }

    /// Answers every DNS query with one address, validated (AD) when it asks for DNSSEC (DO).
    fn answer_with_an_address(query: &[u8]) -> Option<Vec<u8>> {
        let flags = if query[11] == 1 { DNS_FLAG_AD } else { 0 };
        Some(dns_reply(query, flags, &[(None, 1, 60, vec![10, 0, 0, 1])]))
    }

    /// Answers every DNS query that the name does not exist.
    fn answer_nxdomain(query: &[u8]) -> Option<Vec<u8>> {
        Some(dns_reply(query, 3, &[]))
    }

    #[tokio::test]
    async fn dns_step_queries_the_configured_resolver() -> TestResult {
        let server = FakeDns::start(answer_with_an_address).await?;
        let res = run_step(
            &executor()?,
            "DNS",
            json!({ "dnsMonitor": {
                "queryName": "example.com",
                "recordType": "A",
                "hostname": "127.0.0.1",
                "port": server.address.port()
            } }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        assert_eq!(res.is_timeout, None);
        assert_eq!(res.total_attempts, Some(1));
        assert!(res
            .probe_attempts
            .is_some_and(|attempts| attempts.len() == 1));
        let dns = res.dns_response.ok_or("missing DNS response")?;
        assert_eq!(
            dns.records
                .iter()
                .map(|record| record.value.as_str())
                .collect::<Vec<_>>(),
            ["10.0.0.1"]
        );
        assert_eq!(dns.is_dnssec_valid, None);
        Ok(())
    }

    #[tokio::test]
    async fn dns_step_accepts_port_embedded_in_resolver_hostname() -> TestResult {
        let server = FakeDns::start(answer_with_an_address).await?;
        let res = run_step(
            &executor()?,
            "DNS",
            json!({ "dnsMonitor": {
                "queryName": "example.com",
                "recordType": "A",
                "hostname": format!("127.0.0.1:{}", server.address.port()),
            } }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        let dns = res.dns_response.ok_or("missing DNS response")?;
        assert_eq!(
            dns.records
                .iter()
                .map(|record| record.value.as_str())
                .collect::<Vec<_>>(),
            ["10.0.0.1"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn dns_step_without_a_server_asks_each_system_nameserver_in_turn() -> TestResult {
        let silent = FakeDns::start(|_| None).await?;
        let answering = FakeDns::start(answer_with_an_address).await?;
        let dir = tempfile::tempdir()?;
        let resolv_conf = dir.path().join("resolv.conf");
        let nameservers = format!(
            "nameserver {}\nnameserver {}\n",
            silent.address, answering.address
        );
        std::fs::write(&resolv_conf, nameservers)?;
        let exec = executor()?.with_resolv_conf_path(&resolv_conf);
        // The dashboard saves a blank hostname; the step's port only applies to a named server.
        for step in [
            json!({ "dnsMonitor": { "queryName": "example.com", "hostname": "", "timeout": 250 } }),
            json!({ "dnsMonitor": { "queryName": "example.com", "hostname": " ", "port": 9, "timeout": 250 } }),
            json!({ "dnsMonitor": { "queryName": "example.com", "timeout": 250 } }),
        ] {
            let res = run_step(&exec, "DNS", step.clone()).await?;
            assert_eq!(res.is_online, Some(true), "{step}: {}", res.failure_cause);
        }
        // The first does not answer within a quarter second, so the second is asked.
        assert_eq!((silent.queries().len(), answering.queries().len()), (3, 3));
        Ok(())
    }

    #[tokio::test]
    async fn dns_step_looks_up_a_named_server() -> TestResult {
        let server = FakeDns::start(answer_with_an_address).await?;
        let address = server.address;
        let exec = executor()?.with_host_resolver(FakeResolver::answering(&[address.ip()]));
        let res = run_step(
            &exec,
            "DNS",
            json!({ "dnsMonitor": { "queryName": "example.com", "hostname": "dns.example", "port": address.port() } }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        Ok(())
    }

    #[tokio::test]
    async fn dns_steps_without_a_configuration_or_a_name_are_refused() -> TestResult {
        let exec = executor()?;
        for (step, cause) in [
            (json!({}), "DNS configuration not specified"),
            (
                json!({ "dnsMonitor": null }),
                "DNS configuration not specified",
            ),
            (
                json!({ "dnsMonitor": {} }),
                "DNS query name (domain) not specified",
            ),
            (
                json!({ "dnsMonitor": { "queryName": "" } }),
                "DNS query name (domain) not specified",
            ),
        ] {
            let res = run_step(&exec, "DNS", step).await?;
            assert_eq!(res.is_online, None);
            assert_eq!(res.failure_cause, cause);
            assert!(res.dns_response.is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn dns_steps_retry_as_the_step_else_its_configuration_says() -> TestResult {
        let server = FakeDns::start(answer_nxdomain).await?;
        let exec = executor()?;
        let config = json!({
            "queryName": "nx.example",
            "hostname": "127.0.0.1",
            "port": server.address.port(),
            "retries": 1,
        });
        let res = run_step(&exec, "DNS", json!({ "dnsMonitor": config })).await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.failure_cause, "queryA ENOTFOUND nx.example");
        assert_eq!(res.total_attempts, Some(2));
        let res = run_step(
            &exec,
            "DNS",
            json!({ "dnsMonitor": config, "retryCount": 0 }),
        )
        .await?;
        assert_eq!(res.total_attempts, Some(1));
        Ok(())
    }

    #[tokio::test]
    async fn dns_steps_ask_whether_answers_are_validated_when_they_want_to_know() -> TestResult {
        let server = FakeDns::start(answer_with_an_address).await?;
        let fallback = FakeDns::start(answer_with_an_address).await?;
        let dir = tempfile::tempdir()?;
        let resolv_conf = dir.path().join("resolv.conf");
        std::fs::write(&resolv_conf, format!("nameserver {}\n", server.address))?;
        let exec = executor()?
            .with_resolv_conf_path(&resolv_conf)
            .with_dnssec_fallback_server(fallback.address);
        // Without a server of its own, the step asks the validating fallback.
        let step = json!({ "checkDnssec": true, "dnsMonitor": { "queryName": "example.com" } });
        let res = run_step(&exec, "DNS", step).await?;
        assert_eq!(
            res.dns_response.and_then(|dns| dns.is_dnssec_valid),
            Some(true)
        );
        let step = json!({ "checkDnssec": true, "dnsMonitor": {
            "queryName": "example.com",
            "hostname": "127.0.0.1",
            "port": server.address.port(),
        } });
        let res = run_step(&exec, "DNS", step).await?;
        assert_eq!(
            res.dns_response.and_then(|dns| dns.is_dnssec_valid),
            Some(true)
        );
        assert_eq!((server.queries().len(), fallback.queries().len()), (3, 1));
        Ok(())
    }

    #[tokio::test]
    async fn a_self_hosted_probe_that_lost_the_internet_holds_scheduled_failures_of_public_addresses(
    ) -> TestResult {
        let server = FakeDns::start(answer_nxdomain).await?;
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let public = FakeResolver::answering(&[[1, 1, 1, 1].into()]);
        let online_check =
            OnlineCheck::self_hosted_asking(vec![format!("http://{closed}/")], public);
        online_check
            .egress()
            .record(&ReferenceSitesVerdict::ONLINE, Utc::now());
        // A DNS server named in public: the probe looks it up as the fake.
        let exec = executor()?
            .with_host_resolver(FakeResolver::answering(&[[127, 0, 0, 1].into()]))
            .with_online_check(online_check.clone());
        let monitor = json!({
            "_id": "mon-dns",
            "monitorType": "DNS",
            "monitorSteps": { "monitorStepsInstanceArray": [
                { "value": { "id": "step-dns", "dnsMonitor": {
                    "queryName": "nx.example",
                    "hostname": "dns.public.example",
                    "port": server.address.port(),
                } } },
            ] },
        });
        let scheduled =
            probe_egress::run_scheduled(Box::pin(exec.execute_monitor_json(&monitor, "probe-1")))
                .await;
        assert!(scheduled.is_empty());
        let report = online_check.egress_report();
        assert_eq!(report.map(|report| report.held_monitor_count), Some(1));
        // A monitor test is reported as it is.
        let tested = Box::pin(exec.execute_monitor_json(&monitor, "probe-1")).await;
        assert_eq!(tested.len(), 1);
        assert_eq!(tested[0].is_online, Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn a_check_without_memory_for_its_answer_says_nothing_and_a_test_says_why() -> TestResult
    {
        let answer = || async { "x".repeat(400 * 1024) };
        let address = serve(Router::new().route("/", get(answer))).await?;
        let monitor = json!({
            "_id": "mon-large",
            "monitorType": "Website",
            "monitorSteps": { "monitorStepsInstanceArray": [
                { "value": {
                    "id": "step-1",
                    "monitorDestination": format!("http://{address}/"),
                    "useHeadRequest": false,
                } },
            ] },
        });
        let exec = executor()?;
        let time = Duration::from_secs(2);
        for (limit, said) in [
            (CheckLimit::starting_now(time), None),
            (CheckLimit::of_a_test(time), Some(NO_MEMORY_LEFT)),
        ] {
            // The answers to other checks hold all that is shared, and a check has nothing else.
            let all: &SharedMemory = Box::leak(Box::new(SharedMemory::of_megabytes(0, 4)));
            let mut others = [all.share(), all.share()];
            for other in &mut others {
                other.hold_at_least(4 * 1024 * 1024)?;
            }
            let steps = exec.execute_monitor_within(Some(limit), &monitor, "probe-1");
            let steps = check_budget::run(Some(time), Box::pin(steps));
            let results = answers_memory::counted_in(all, steps).await;
            let why = results.first().map(|result| result.failure_cause.as_str());
            assert_eq!(why, said);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_without_its_internet_access_holds_the_failed_scripts_of_public_addresses(
    ) -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let sites = vec![format!("http://{closed}/")];
        let public = FakeResolver::answering(&[[1, 1, 1, 1].into()]);
        let self_hosted = OnlineCheck::self_hosted_asking(sites.clone(), public);
        self_hosted
            .egress()
            .record(&ReferenceSitesVerdict::ONLINE, Utc::now());
        let self_hosted = executor()?.with_online_check(self_hosted);
        let on_cloud = executor()?.with_online_check(OnlineCheck::asking(sites));
        for monitor_type in ["Custom JavaScript Code", "Synthetic Monitor"] {
            for (exec, address, is_held) in [
                (&self_hosted, "https://www.example.com", true),
                (&self_hosted, "https://10.0.0.5", false),
                (&on_cloud, "https://www.example.com", true),
            ] {
                let monitor = json!({
                    "_id": "mon-script",
                    "monitorType": monitor_type,
                    "monitorSteps": { "monitorStepsInstanceArray": [
                        { "value": {
                            "id": "step-script",
                            "customCode": format!("throw new Error('{address} is down');"),
                            "browserTypes": ["Chromium"],
                            "screenSizeTypes": ["Desktop"],
                        } },
                    ] },
                });
                let check = Box::pin(exec.execute_monitor_json(&monitor, "probe-1"));
                let results = probe_egress::run_scheduled(check).await;
                assert_eq!(results.is_empty(), is_held, "{monitor_type} of {address}");
                assert!(results.iter().all(|result| result.is_online == Some(false)));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_is_offline_reports_no_dns_result() -> TestResult {
        let server = FakeDns::start(answer_nxdomain).await?;
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let exec = executor()?
            .with_host_resolver(FakeResolver::failing("no such host"))
            .with_online_check(OnlineCheck::asking(vec![format!("http://{closed}/")]));
        // A server that knows no such name, and one whose own name does not resolve.
        for server_name in ["127.0.0.1", "ns1.example.com"] {
            let monitor = json!({
                "_id": "mon-dns",
                "monitorType": "DNS",
                "monitorSteps": { "monitorStepsInstanceArray": [
                    { "value": { "id": "step-dns", "dnsMonitor": {
                        "queryName": "nx.example",
                        "hostname": server_name,
                        "port": server.address.port(),
                    } } },
                ] },
            });
            let results = Box::pin(exec.execute_monitor_json(&monitor, "probe-1")).await;
            assert!(results.is_empty(), "{server_name}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn dns_steps_report_servers_that_do_not_resolve() -> TestResult {
        let exec = executor()?.with_host_resolver(FakeResolver::failing("no such host"));
        let dns = run_step(
            &exec,
            "DNS",
            json!({ "dnsMonitor": { "queryName": "example.com", "hostname": "dns.example" } }),
        )
        .await?;
        assert_eq!(dns.is_online, Some(false));
        assert_eq!(
            dns.failure_cause,
            "Could not resolve DNS server 'dns.example'"
        );
        assert_eq!(dns.dns_response.and_then(|d| d.is_timeout), Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn server_name_lookups_give_up_at_the_check_timeout() -> TestResult {
        let exec = executor_with(&[("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS", "1000")])?
            .with_host_resolver(FakeResolver::hanging());
        let (dns, dnssec) = tokio::join!(
            run_step(
                &exec,
                "DNS",
                json!({ "dnsMonitor": { "queryName": "example.com", "hostname": "dns.example" } }),
            ),
            run_step(
                &exec,
                "DNSSEC",
                json!({ "domainName": "example.com", "resolvers": ["dns.example"] }),
            ),
        );
        let (dns, dnssec) = (dns?, dnssec?);
        assert_eq!(
            dns.failure_cause,
            "Timed out resolving DNS server 'dns.example'"
        );
        assert_eq!(dns.dns_response.and_then(|d| d.is_timeout), Some(true));
        assert_eq!(
            dnssec.failure_cause,
            "Timed out resolving DNSSEC resolver 'dns.example'"
        );
        assert_eq!(
            dnssec.dnssec_response.and_then(|d| d.is_timeout),
            Some(true)
        );
        Ok(())
    }

    #[tokio::test]
    async fn dnssec_step_queries_the_configured_resolvers() -> TestResult {
        // DNSKEY and DS from the primary resolver, one A query per resolver, and NS enumeration.
        let resolver = start_dns(4).await?;
        let res = run_step(
            &executor()?,
            "DNSSEC",
            json!({ "dnssecMonitor": { "domainName": "example.com", "resolvers": [resolver.to_string()] } }),
        )
        .await?;
        let dnssec = res.dnssec_response.ok_or("missing DNSSEC response")?;
        assert_eq!(dnssec.domain_name, "example.com");
        assert_eq!(dnssec.resolver_checks.len(), 1);
        assert_eq!(dnssec.resolver_checks[0].resolver, "127.0.0.1");
        assert_eq!(dnssec.resolver_checks[0].error, None);
        assert!(!dnssec.is_zone_signed);
        // An unsigned zone answers, but its chain does not validate.
        assert_eq!(res.is_online, Some(true));
        assert_eq!(res.failure_cause, "DNSSEC chain validation failed.");
        assert_eq!(res.total_attempts, Some(1));
        Ok(())
    }

    #[tokio::test]
    async fn a_dnssec_chain_that_does_not_validate_is_checked_again_a_second_later() -> TestResult {
        // Five queries a sweep (DNSKEY, DS, SOA, A, NS).
        let resolver = start_dns(10).await?;
        let started = std::time::Instant::now();
        let res = run_step(
            &executor()?,
            "DNSSEC",
            json!({ "dnssecMonitor": {
                "domainName": "example.com",
                "resolvers": [resolver.to_string()],
                "retries": 1,
            } }),
        )
        .await?;
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(res.is_online, Some(true));
        assert_eq!(res.failure_cause, "DNSSEC chain validation failed.");
        assert_eq!(res.total_attempts, Some(2));
        let attempts = res.probe_attempts.ok_or("missing attempts")?;
        assert!(attempts.iter().map(|a| a.attempt_number).eq([1, 2]));
        assert!(attempts.iter().all(|a| a.is_online
            && a.failure_cause.as_deref() == Some("DNSSEC chain validation failed.")));
        // The second sweep was answered too.
        let dnssec = res.dnssec_response.ok_or("missing DNSSEC response")?;
        assert_eq!(dnssec.resolver_checks[0].error, None);
        Ok(())
    }

    #[tokio::test]
    async fn dnssec_step_rejects_invalid_resolver_entries() -> TestResult {
        // Entries `DnssecMonitorUtil.isValidHostnameOrIP` rejects, even where a lookup would answer.
        let exec =
            executor()?.with_host_resolver(FakeResolver::answering(&[[127, 0, 0, 1].into()]));
        for entry in [
            "no\0such-host",
            "dns example",
            "-dns.example",
            "dns.example.",
            "dns_1.example",
        ] {
            let res = run_step(
                &exec,
                "DNSSEC",
                json!({ "domainName": "example.com", "resolvers": ["127.0.0.1", entry] }),
            )
            .await?;
            assert_eq!(res.is_online, Some(false));
            assert_eq!(res.failure_cause, format!("Invalid resolver: {entry}"));
            let dnssec = res.dnssec_response.ok_or("missing DNSSEC response")?;
            assert_eq!(dnssec.domain_name, "example.com");
            assert_eq!(dnssec.is_timeout, None);
            assert!(dnssec.resolver_checks.is_empty());
        }
        Ok(())
    }

    #[tokio::test]
    async fn dnssec_step_reports_a_resolver_name_that_does_not_resolve() -> TestResult {
        let exec = executor()?.with_host_resolver(FakeResolver::failing("no such host"));
        let res = run_step(
            &exec,
            "DNSSEC",
            json!({ "domainName": "example.com", "resolvers": ["127.0.0.1", "dns.example"] }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(
            res.failure_cause,
            "Could not resolve DNSSEC resolver 'dns.example'"
        );
        let dnssec = res.dnssec_response.ok_or("missing DNSSEC response")?;
        assert_eq!(dnssec.is_timeout, None);
        assert!(dnssec.resolver_checks.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn dnssec_resolvers_default_to_public_resolvers_on_port_53() -> TestResult {
        for cfg in [
            json!({}),
            json!({ "resolvers": [] }),
            json!({ "resolvers": ["", 7] }),
        ] {
            assert_eq!(
                dnssec_resolver_entries(&cfg),
                DEFAULT_DNSSEC_RESOLVERS.to_vec(),
                "{cfg}"
            );
        }
        let exec =
            executor()?.with_host_resolver(FakeResolver::answering(&[[192, 0, 2, 53].into()]));
        let cfg = json!({ "resolvers": ["9.9.9.9", "[::1]:5353", "::1", "dns.example"] });
        assert_eq!(
            exec.resolve_dnssec_resolvers(&cfg, Duration::from_secs(5), 0)
                .await,
            Ok(vec![
                "9.9.9.9:53".parse::<SocketAddr>()?,
                "[::1]:5353".parse()?,
                "[::1]:53".parse()?,
                "192.0.2.53:53".parse()?,
            ])
        );
        Ok(())
    }

    #[tokio::test]
    async fn domain_step_reads_registration_data_from_rdap() -> TestResult {
        let app = Router::new().route(
            "/domain/example.com",
            get(|| async {
                Json(json!({
                    "ldhName": "EXAMPLE.COM",
                    "events": [{ "eventAction": "expiration", "eventDate": "2030-08-13T04:00:00Z" }]
                }))
            }),
        );
        let addr = serve(app).await?;
        let exec = executor()?.with_rdap_base_url(format!("http://{addr}/domain/"));

        let found = run_step(
            &exec,
            "Domain",
            json!({ "domainMonitor": { "domainName": "Example.COM." } }),
        )
        .await?;
        assert_eq!(found.is_online, Some(true), "{}", found.failure_cause);
        assert_eq!(found.is_timeout, Some(false));
        assert_eq!(found.total_attempts, Some(1));
        let domain = found.domain_response.ok_or("missing domain response")?;
        assert_eq!(domain.domain_name, "example.com");
        assert!(domain.expires_date.is_some());
        let attempts = domain.probe_attempts.ok_or("missing attempts")?;
        assert!(attempts.len() == 1 && attempts[0].is_online);

        // A registry that says the domain is not registered has shown the network works: the
        // failure is reported however the probe's online check would answer.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let exec = exec.with_online_check(OnlineCheck::asking(vec![format!("http://{closed}/")]));
        let missing = run_step(
            &exec,
            "Domain",
            json!({ "domainName": "missing.org", "lookupMethod": "RDAP" }),
        )
        .await?;
        let not_registered = format!(
            "The registry's RDAP service reports that this domain is not registered (HTTP 404 from http://{addr}/domain/missing.org)."
        );
        assert_eq!(missing.is_online, Some(false));
        assert_eq!(missing.failure_cause, not_registered);
        assert_eq!(missing.is_timeout, Some(false));
        assert_eq!(missing.total_attempts, Some(1));
        let domain = missing.domain_response.ok_or("missing domain response")?;
        assert!(!domain.is_online);
        assert_eq!(domain.domain_name, "missing.org");
        assert_eq!(domain.failure_cause, not_registered);
        assert_eq!(domain.lookup_method, Some(DomainLookupMethod::Rdap));
        Ok(())
    }

    /// A registry at the returned base URL that counts its visitors and answers each with
    /// `status` after `delay`.
    async fn counted_registry(
        status: http::StatusCode,
        delay: Duration,
    ) -> std::io::Result<(String, Arc<AtomicUsize>)> {
        let visits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&visits);
        let app = Router::new().route(
            "/domain/{name}",
            get(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(delay).await;
                    status
                }
            }),
        );
        Ok((format!("http://{}/domain/", serve(app).await?), visits))
    }

    #[tokio::test]
    async fn a_domain_lookup_that_fails_is_tried_again_a_second_later() -> TestResult {
        let (registry, visits) =
            counted_registry(http::StatusCode::SERVICE_UNAVAILABLE, Duration::ZERO).await?;
        let exec = executor()?
            .with_rdap_base_url(&registry)
            .with_whois_server(None);
        let started = std::time::Instant::now();
        let res = run_step(
            &exec,
            "Domain",
            json!({ "domainMonitor": { "domainName": "example.com", "retries": 1 } }),
        )
        .await?;
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(visits.load(Ordering::SeqCst), 2);
        assert_eq!(res.is_online, Some(false));
        assert_eq!(
            res.failure_cause,
            format!("RDAP server returned HTTP 503 for {registry}example.com.")
        );
        assert_eq!(res.total_attempts, Some(2));
        let attempts = res.probe_attempts.ok_or("missing attempts")?;
        assert!(attempts.iter().map(|a| a.attempt_number).eq([1, 2]));
        assert!(attempts
            .iter()
            .all(|a| !a.is_online && a.failure_cause.as_ref() == Some(&res.failure_cause)));
        let domain = res.domain_response.ok_or("missing domain response")?;
        assert_eq!(domain.lookup_method, Some(DomainLookupMethod::Auto));
        Ok(())
    }

    #[tokio::test]
    async fn a_domain_lookup_that_times_out_is_reported_in_the_probe_s_words() -> TestResult {
        let (registry, _) = counted_registry(http::StatusCode::OK, Duration::from_secs(5)).await?;
        let exec = executor()?
            .with_rdap_base_url(registry)
            .with_whois_server(None);
        let res = run_step(
            &exec,
            "Domain",
            json!({ "domainName": "example.com", "requestTimeoutInMs": 200 }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(
            res.failure_cause,
            "Request was tried 1 times and it timed out."
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_is_offline_reports_no_domain_result() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let exec = executor()?
            .with_rdap_base_url(format!("http://{closed}/domain/"))
            .with_online_check(OnlineCheck::asking(vec![format!("http://{closed}/")]));
        let reported = Box::pin(exec.execute_step(
            "Domain",
            "proj-1",
            "mon-1",
            "step-1",
            "probe-1",
            &json!({ "domainName": "example.com" }),
        ))
        .await;
        assert!(reported.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn domain_step_rejects_invalid_names_without_a_lookup() -> TestResult {
        let res = run_step(
            &executor()?,
            "Domain",
            json!({ "domainMonitor": { "domainName": "not_a_domain" } }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(
            res.failure_cause,
            "\"not_a_domain\" is not a valid domain name."
        );
        assert_eq!(res.domain_response.and_then(|d| d.total_attempts), Some(0));
        Ok(())
    }

    #[tokio::test]
    async fn ntp_step_queries_the_step_destination_and_port() -> TestResult {
        for written_into_the_destination in [false, true] {
            let socket = UdpSocket::bind("127.0.0.1:0").await?;
            let port = socket.local_addr()?.port();
            let server = tokio::spawn(answer_ntp(socket));
            let step = if written_into_the_destination {
                json!({
                    "monitorDestination": { "_type": "Hostname", "value": format!("127.0.0.1:{port}") },
                    "monitorDestinationPort": { "_type": "Port", "value": 9 }
                })
            } else {
                json!({
                    "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                    "monitorDestinationPort": { "_type": "Port", "value": port }
                })
            };
            let res = run_step(&executor()?, "NTP", step).await?;
            joined(server).await??;
            assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
            assert_eq!(res.monitor_destination_port, Some(TaggedPort(port)));
            assert!(res.ntp_response.is_some_and(|ntp| ntp.is_synchronized));
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_ntp_step_tries_a_silent_server_again_and_counts_the_attempts() -> TestResult {
        let silent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = silent.local_addr()?;
        let res = run_step(
            &executor()?,
            "NTP",
            json!({
                "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": addr.port() },
                "requestTimeoutInMs": 100,
                "retryCount": 1,
            }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(
            res.failure_cause,
            format!("No NTP reply from {addr} within 0.1 seconds. Tried 2 times.")
        );
        // A server that never answered took no time to.
        assert_eq!(res.response_time_in_ms, None);
        assert_eq!(res.total_attempts, Some(2));
        assert_eq!(res.probe_attempts.map(|a| a.len()), Some(2));
        assert_eq!(
            res.request_failed_details.map(|d| d.failed_phase),
            Some(crate::wire::RequestFailedPhase::RequestTimeout)
        );
        assert_eq!(res.ntp_response.and_then(|ntp| ntp.port), Some(addr.port()));
        Ok(())
    }

    #[tokio::test]
    async fn an_ntp_step_without_a_server_fails_without_asking_anyone() -> TestResult {
        for step in [
            json!({}),
            json!({ "monitorDestination": { "_type": "Hostname", "value": " " } }),
        ] {
            let res = run_step(&executor()?, "NTP", step).await?;
            assert_eq!(res.is_online, Some(false));
            assert_eq!(res.failure_cause, "NTP server is not specified.");
            assert!(res.ntp_response.is_none());
        }
        Ok(())
    }

    #[test]
    fn ntp_targets_are_read_as_the_ts_probe_reads_them() {
        for (destination, step_port, host, port) in [
            ("time.example", None, "time.example", 123),
            ("time.example", Some(1123), "time.example", 1123),
            ("time.example:2123", Some(1123), "time.example", 2123),
            ("time.example:0", Some(1123), "time.example", 1123),
            ("time.example:http", None, "time.example", 123),
            ("192.0.2.1:2123", None, "192.0.2.1", 2123),
            ("2001:db8::1", Some(1123), "2001:db8::1", 1123),
            ("[2001:db8::1]", None, "2001:db8::1", 123),
            ("[2001:db8::1]:2123", Some(1123), "2001:db8::1", 2123),
            ("ntp://[2001:db8::1]:2123", None, "2001:db8::1", 2123),
            ("ntp://time.example", Some(1123), "time.example", 1123),
            (" time.example ", None, "time.example", 123),
        ] {
            assert_eq!(
                ntp_target(destination, step_port),
                (host.to_string(), port),
                "{destination}"
            );
        }
    }

    #[tokio::test]
    async fn external_status_page_step_checks_the_named_components() -> TestResult {
        let app = Router::new().route(
            "/summary.json",
            get(|| async {
                Json(json!({
                    "status": { "indicator": "none" },
                    "components": [{ "id": "1", "name": "API", "group": false, "status": "operational" }],
                    "incidents": []
                }))
            }),
        );
        let addr = serve(app).await?;
        let res = run_step(
            &executor()?,
            "External Status Page",
            json!({ "externalStatusPageMonitor": {
                "statusPageUrl": format!("http://{addr}/summary.json"),
                "provider": "Auto",
                "componentGroupName": "Core",
                "componentNames": ["API"]
            } }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        let page = res
            .external_status_page_response
            .ok_or("missing status page response")?;
        assert_eq!(page.component_names, Some(vec!["API".to_string()]));
        assert_eq!(page.component_group_name.as_deref(), Some("Core"));
        Ok(())
    }

    /// A monitor saved before it could watch several components has one filter: every component
    /// whose name contains it (#17127).
    #[tokio::test]
    async fn an_old_monitor_watches_the_components_whose_names_contain_its_filter() -> TestResult {
        let app = Router::new().route(
            "/summary.json",
            get(|| async {
                Json(json!({
                    "components": [
                        { "id": "1", "name": "Git Operations", "status": "major_outage" },
                        { "id": "2", "name": "Copilot", "status": "operational" }
                    ],
                    "incidents": [{ "name": "Copilot is slow", "components": [{ "id": "2" }] }]
                }))
            }),
        );
        let addr = serve(app).await?;
        let res = run_step(
            &executor()?,
            "External Status Page",
            json!({ "externalStatusPageMonitor": {
                "statusPageUrl": format!("http://{addr}/summary.json"),
                "provider": "Auto",
                "componentName": "Operations",
                "timeout": 10000,
                "retries": 3
            } }),
        )
        .await?;
        let page = res
            .external_status_page_response
            .ok_or("missing status page response")?;
        assert_eq!(page.component_names, Some(vec!["*Operations*".to_string()]));
        assert_eq!(page.component_name.as_deref(), Some("Operations"));
        assert_eq!(page.component_statuses.len(), 1);
        assert_eq!(page.component_statuses[0].name, "Git Operations");
        assert_eq!(page.overall_status, "major_outage");
        assert_eq!(page.active_incident_count, 0);
        assert_eq!(page.incidents_outside_scope_count, Some(1));
        Ok(())
    }

    #[tokio::test]
    async fn sql_query_steps_need_a_configuration_a_host_and_a_query() -> TestResult {
        let exec = executor()?;
        for (step, cause) in [
            (json!({}), "SQL monitor configuration not specified"),
            (
                json!({ "sqlMonitor": null }),
                "SQL monitor configuration not specified",
            ),
            (
                json!({ "sqlMonitor": { "query": "SELECT 1" } }),
                "Database host not specified",
            ),
            (
                json!({ "sqlMonitor": { "host": "db.internal" } }),
                "SQL query not specified",
            ),
        ] {
            let res = run_step(&exec, "SQL Query", step).await?;
            assert_eq!(res.is_online, None);
            assert_eq!(res.failure_cause, cause);
            assert!(res.sql_query_monitor_response.is_none());
        }
        Ok(())
    }

    /// A SQL Query step against the database at `addr`.
    fn sql_query_step(addr: SocketAddr, retry_count: u32) -> Value {
        json!({
            "id": "step-sql",
            "retryCount": retry_count,
            "sqlMonitor": {
                "databaseType": "PostgreSQL",
                "host": addr.ip().to_string(),
                "port": addr.port(),
                "databaseName": "app",
                "username": "monitor",
                "password": concat!("hun", "ter2"),
                "query": "SELECT pg_sleep(30)",
            },
        })
    }

    #[tokio::test]
    async fn a_sql_query_step_runs_its_query_as_often_as_the_step_says() -> TestResult {
        let server = sql::fakes::postgres(sql::fakes::script(vec![(
            "DECLARE",
            sql::fakes::Answer::Error(
                "57014".to_string(),
                "canceling statement due to statement timeout".to_string(),
            ),
        )]))
        .await?;
        let res = run_step(&executor()?, "SQL Query", sql_query_step(server.addr, 1)).await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(
            res.failure_cause,
            "canceling statement due to statement timeout"
        );
        assert_eq!(res.total_attempts, Some(2));
        assert_eq!(res.probe_attempts.map(|attempts| attempts.len()), Some(2));
        assert_eq!(
            res.sql_query_monitor_response
                .and_then(|sql| sql.query_error)
                .as_deref(),
            Some("canceling statement due to statement timeout")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_is_offline_reports_no_sql_query_result() -> TestResult {
        // Neither the database nor the one reference site can be reached.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let exec =
            executor()?.with_online_check(OnlineCheck::asking(vec![format!("http://{closed}/")]));
        let monitor = json!({
            "_id": "mon-sql",
            "monitorType": "SQL Query",
            "monitorSteps": { "monitorStepsInstanceArray": [
                { "value": sql_query_step(closed, 0) },
            ] },
        });
        let results = Box::pin(exec.execute_monitor_json(&monitor, "probe-1")).await;
        assert!(results.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn database_steps_need_a_configuration_and_a_host() -> TestResult {
        let exec = executor()?;
        for (step, cause) in [
            (json!({}), "Database monitor configuration not specified"),
            (
                json!({ "databaseMonitor": false }),
                "Database monitor configuration not specified",
            ),
            (
                json!({ "databaseMonitor": { "databaseType": "MySQL" } }),
                "Database host not specified",
            ),
            (
                json!({ "databaseMonitor": "db.internal" }),
                "Database host not specified",
            ),
        ] {
            let res = run_step(&exec, "Database", step).await?;
            assert_eq!(res.is_online, None);
            assert_eq!(res.failure_cause, cause);
            assert!(res.database_monitor_response.is_none());
        }
        Ok(())
    }

    /// A Database step against the PostgreSQL database at `addr`.
    fn database_step(addr: SocketAddr, retry_count: u32) -> Value {
        json!({
            "id": "step-db",
            "retryCount": retry_count,
            "databaseMonitor": {
                "databaseType": "PostgreSQL",
                "host": addr.ip().to_string(),
                "port": addr.port(),
                "databaseName": "app",
                "username": "monitor",
                "password": concat!("hun", "ter2"),
                "enabledMetricGroups": ["Storage"],
            },
        })
    }

    #[tokio::test]
    async fn a_database_step_reports_its_check() -> TestResult {
        let server = sql::fakes::postgres(sql::fakes::script(vec![(
            "has_stats_access",
            sql::fakes::Answer::Rows(
                vec![sql::fakes::FakeColumn::pg("engine_version", 25)],
                vec![vec![Some(b"PostgreSQL 16.4".to_vec())]],
            ),
        )]))
        .await?;
        let res = run_step(&executor()?, "Database", database_step(server.addr, 0)).await?;
        assert_eq!(res.is_online, Some(true));
        assert_eq!(res.is_timeout, None);
        assert_eq!(res.failure_cause, "");
        assert_eq!(res.total_attempts, Some(1));
        let db = res
            .database_monitor_response
            .ok_or("no database response")?;
        assert_eq!(res.response_time_in_ms, Some(db.response_time_in_ms));
        assert_eq!(res.probe_attempts, db.probe_attempts);
        assert_eq!(db.engine_version.as_deref(), Some("PostgreSQL 16.4"));
        assert_eq!(db.collected_groups, ["Storage"]);
        Ok(())
    }

    #[tokio::test]
    async fn a_database_step_is_tried_as_often_as_the_step_says() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let res = run_step(&executor()?, "Database", database_step(closed, 1)).await?;
        let cause = format!("connect ECONNREFUSED ***:{}", closed.port());
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.failure_cause, cause);
        assert_eq!(res.total_attempts, Some(2));
        assert_eq!(res.probe_attempts.map(|attempts| attempts.len()), Some(2));
        assert_eq!(
            res.database_monitor_response
                .and_then(|db| db.connection_error)
                .as_deref(),
            Some(cause.as_str())
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_is_offline_reports_no_database_result() -> TestResult {
        // Neither the database nor the one reference site can be reached.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let exec =
            executor()?.with_online_check(OnlineCheck::asking(vec![format!("http://{closed}/")]));
        let monitor = json!({
            "_id": "mon-db",
            "monitorType": "Database",
            "monitorSteps": { "monitorStepsInstanceArray": [
                { "value": database_step(closed, 0) },
            ] },
        });
        let results = Box::pin(exec.execute_monitor_json(&monitor, "probe-1")).await;
        assert!(results.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn custom_code_step_reports_the_script_result() -> TestResult {
        let exec = executor()?;
        let ok = run_step(
            &exec,
            "Custom JavaScript Code",
            json!({ "customCode": "console.log('hi'); return { data: { v: 42 } };" }),
        )
        .await?;
        assert_eq!(ok.is_online, Some(true));
        let cc = ok
            .custom_code_monitor_response
            .ok_or("missing custom code response")?;
        assert_eq!(cc.result, Some(json!({ "v": 42 })));
        assert_eq!(cc.log_messages, vec!["hi".to_string()]);

        let failed = run_step(
            &exec,
            "Custom JavaScript Code",
            json!({ "customCode": "throw 'boom';" }),
        )
        .await?;
        assert_eq!(failed.is_online, Some(false));
        assert_eq!(failed.failure_cause, "boom");
        Ok(())
    }

    #[tokio::test]
    async fn synthetic_step_runs_on_the_configured_browser_runner() -> TestResult {
        let app = Router::new().route(
            "/run",
            post(|| async {
                Json(json!({ "result": { "ok": true }, "logMessages": [], "capturedMetrics": [], "executionTimeInMS": 5.0 }))
            }),
        );
        let addr = serve(app).await?;
        let runner_url = format!("http://{addr}");
        let exec = executor_with(&[("PROBE_BROWSER_RUNNER_URL", runner_url.as_str())])?;
        let res = run_step(
            &exec,
            "Synthetic Monitor",
            json!({ "customCode": "return 1;", "browserTypes": ["Chromium", "Netscape"], "screenSizeTypes": ["Desktop"] }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        let runs = res
            .synthetic_monitor_response
            .ok_or("missing synthetic response")?;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].result, Some(json!({ "ok": true })));
        Ok(())
    }

    #[tokio::test]
    async fn synthetic_step_reads_retry_count_on_error_and_retries_failing_script() -> TestResult {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_ref = Arc::clone(&attempts);
        let app = Router::new().route(
            "/run",
            post(move || {
                let attempts = Arc::clone(&attempts_ref);
                async move {
                    let n = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        Json(json!({
                            "scriptError": "flaky element not found",
                            "logMessages": [],
                            "capturedMetrics": [],
                            "executionTimeInMS": 12.0
                        }))
                    } else {
                        Json(json!({
                            "result": { "recovered": true },
                            "logMessages": [],
                            "capturedMetrics": [],
                            "executionTimeInMS": 15.0
                        }))
                    }
                }
            }),
        );
        let addr = serve(app).await?;
        let runner_url = format!("http://{addr}");
        let exec = executor_with(&[("PROBE_BROWSER_RUNNER_URL", runner_url.as_str())])?
            .with_synthetic_retry_delay(Duration::from_millis(1));
        let res = run_step(
            &exec,
            "Synthetic Monitor",
            json!({
                "customCode": "return 1;",
                "browserTypes": ["Chromium"],
                "screenSizeTypes": ["Desktop"],
                "retryCountOnError": 2
            }),
        )
        .await?;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        let runs = res
            .synthetic_monitor_response
            .ok_or("missing synthetic response")?;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].total_attempts, Some(2));
        let history = runs[0]
            .retry_attempts
            .as_ref()
            .ok_or("missing retry_attempts")?;
        assert_eq!(history.len(), 2);
        assert_eq!(
            history[0].script_error.as_deref(),
            Some("flaky element not found")
        );
        assert_eq!(history[1].script_error, None);
        Ok(())
    }

    #[tokio::test]
    async fn private_network_hint_propagates_to_http_status_page_custom_code_and_synthetic(
    ) -> TestResult {
        let seen_hint = Arc::new(Mutex::new(None::<String>));
        let seen_ref = Arc::clone(&seen_hint);
        let app = Router::new().route(
            "/run",
            post(move |Json(job): Json<Value>| {
                let seen = Arc::clone(&seen_ref);
                async move {
                    *seen.lock() = job
                        .get("privateNetworkHint")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    Json(json!({ "result": "ok", "executionTimeInMS": 5.0 }))
                }
            }),
        );
        let addr = serve(app).await?;
        let runner_url = format!("http://{addr}");

        // Self-hosted global probe (REGISTER_PROBE_KEY set, billing off)
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:9"),
            ("PROBE_ID", "probe-global"),
            ("PROBE_KEY", "a-strong-random-key-global"),
            ("REGISTER_PROBE_KEY", "reg-key-global"),
            ("PROBE_BROWSER_RUNNER_URL", runner_url.as_str()),
            ("PROBE_HOLD_RESULTS_WHEN_OFFLINE", "false"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let expected_hint = cfg.private_network_refusal_hint();
        assert!(expected_hint.contains("probes.<name>.allowPrivateNetworkMonitors"));
        let exec = MonitorExecutor::from_config(&cfg);

        // Website (literal private IP reports Node EgressGuard reason + probe hint)
        let web = run_step(
            &exec,
            "Website",
            json!({ "monitorDestination": "http://10.0.0.5/" }),
        )
        .await?;
        assert_eq!(
            web.failure_cause,
            format!("Monitor target host 10.0.0.5 is not allowed: private network address.{expected_hint}")
        );

        // API (literal private IP reports Node EgressGuard reason + probe hint)
        let api = run_step(
            &exec,
            "API",
            json!({ "monitorDestination": "http://192.168.1.10/api", "requestType": "GET" }),
        )
        .await?;
        assert_eq!(
            api.failure_cause,
            format!("Monitor target host 192.168.1.10 is not allowed: private network address.{expected_hint}")
        );

        // External Status Page
        let sp = run_step(
            &exec,
            "External Status Page",
            json!({
                "externalStatusPageMonitor": {
                    "statusPageUrl": "http://172.16.0.10/summary.json"
                }
            }),
        )
        .await?;
        assert_eq!(
            sp.failure_cause,
            format!("Monitor target host 172.16.0.10 is not allowed: private network address.{expected_hint}")
        );

        // Custom JavaScript Code
        let cc = run_step(
            &exec,
            "Custom JavaScript Code",
            json!({
                "customCode": "await axios.get('http://10.0.0.5/');"
            }),
        )
        .await?;
        assert!(
            cc.failure_cause.contains(expected_hint),
            "custom code missing hint: {}",
            cc.failure_cause
        );
        assert!(!cc.failure_cause.contains("10.0.0.5"));

        // Synthetic forwards privateNetworkHint to browser runner
        let _ = run_step(
            &exec,
            "Synthetic Monitor",
            json!({
                "customCode": "return 1;",
                "browserTypes": ["Chromium"],
                "screenSizeTypes": ["Desktop"]
            }),
        )
        .await?;
        assert_eq!(seen_hint.lock().as_deref(), Some(expected_hint));
        Ok(())
    }

    #[tokio::test]
    async fn synthetic_step_without_a_runner_reports_the_failure() -> TestResult {
        let res = run_step(
            &executor()?,
            "Synthetic Monitor",
            json!({ "customCode": "return 1;", "browserTypes": ["Chromium"], "screenSizeTypes": ["Desktop"] }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        assert!(!res.failure_cause.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_type_the_probe_does_not_check_gets_the_bare_result() -> TestResult {
        let res = run_step(&executor()?, "Manual", json!({ "monitorDestination": "x" })).await?;
        assert_eq!(res.is_online, None);
        assert_eq!(res.failure_cause, "");
        assert_eq!(res.monitor_destination, None);
        assert_eq!(res.monitor_step_id.as_str(), "step-1");
        Ok(())
    }

    #[test]
    fn request_headers_keep_strings_numbers_and_booleans() {
        let map = extract_request_headers(Some(&json!({ "a": "1", "b": 2, "c": true, "d": null })));
        assert_eq!(
            map,
            BTreeMap::from([
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "2".to_string()),
                ("c".to_string(), "true".to_string()),
            ])
        );
        assert!(extract_request_headers(Some(&json!("not a map"))).is_empty());
        assert!(extract_request_headers(None).is_empty());
    }

    #[test]
    fn totp_secrets_accept_full_specs_and_bare_base32_strings() {
        let secrets = parse_totp_secrets(Some(&json!({
            "FULL": { "secret": "JBSWY3DPEHPK3PXP", "algorithm": "SHA256", "digits": 8, "period": 60 },
            "BARE": "JBSWY3DPEHPK3PXP",
            "BAD": 5
        })));
        assert_eq!(secrets.len(), 2);
        assert_eq!(
            secrets.get("FULL"),
            Some(&TotpSecretSpec {
                secret: "JBSWY3DPEHPK3PXP".to_string(),
                algorithm: TotpAlgorithm::Sha256,
                digits: 8,
                period: 60,
            })
        );
        assert_eq!(
            secrets
                .get("BARE")
                .map(|s| (s.algorithm, s.digits, s.period)),
            Some((TotpAlgorithm::Sha1, 6, 30))
        );
    }

    #[test]
    fn host_and_port_come_from_urls_host_port_pairs_or_the_default() {
        for (dest, expected) in [
            ("https://example.com", ("example.com", 443)),
            ("http://example.com:8080/x", ("example.com", 8080)),
            ("example.com:8443", ("example.com", 8443)),
            ("example.com", ("example.com", 443)),
            // No host in the URL, an unparseable URL and a non-numeric port all keep the input.
            ("file:///etc/hosts", ("file:///etc/hosts", 443)),
            ("https://exa mple.com", ("https://exa mple.com", 443)),
            ("example.com:https", ("example.com:https", 443)),
        ] {
            assert_eq!(
                parse_host_port(dest, 443),
                (expected.0.to_string(), expected.1),
                "{dest}"
            );
        }
    }

    #[test]
    fn ports_and_destinations_parse_from_wire_values() {
        assert_eq!(extract_port(Some(&json!(8080))), Some(8080));
        assert_eq!(extract_port(Some(&json!({ "value": "8081" }))), Some(8081));
        assert_eq!(extract_port(Some(&json!(70000))), None);
        assert_eq!(extract_port(Some(&json!("bad"))), None);
        assert!(matches!(
            destination_for_host("example.com"),
            TaggedDestination::Hostname(_)
        ));
        assert!(matches!(
            destination_for_host("::1"),
            TaggedDestination::Ip(_)
        ));
    }

    #[tokio::test]
    async fn executes_network_device_and_snmp_monitor_steps(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::monitors::snmp::{
            decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind,
            PDU_GET_RESPONSE,
        };
        use tokio::net::UdpSocket;

        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break };
                        let Ok(req) = decode_snmp_message(&buf[..len]) else { continue };
                        let vbs = vec![SnmpVarbind {
                            oid: "1.3.6.1.2.1.1.1.0".to_string(),
                            value: SnmpValue::OctetString(b"Core Firewall".to_vec()),
                        }];
                        if let Ok(pkt) = encode_snmp_v1_v2c_message(
                            req.version,
                            req.community.as_deref().unwrap_or("public"),
                            PDU_GET_RESPONSE,
                            req.request_id,
                            0,
                            0,
                            &vbs,
                        ) {
                            let _ = sock.send_to(&pkt, peer).await;
                        }
                    }
                }
            }
        });

        let env = ou_config::EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-snmp-step"),
            ("PROBE_KEY", "a-strong-random-key-for-snmp-step"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(loopback_ssrf_policy());

        for monitor_type in ["Network Device", "SNMP"] {
            let monitor = json!({
                "_id": "mon-snmp-1",
                "projectId": "proj-1",
                "monitorType": monitor_type,
                "monitorSteps": {
                    "monitorStepsInstanceArray": [{
                        "id": "step-snmp-1",
                        "snmpMonitor": {
                            "snmpVersion": "2c",
                            "hostname": "127.0.0.1",
                            "port": addr.port(),
                            "communityString": "public",
                            "timeout": 2000,
                            "retries": 0,
                            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
                        }
                    }]
                }
            });
            let results = exec.execute_monitor_json(&monitor, "probe-snmp-step").await;
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].is_online, Some(true), "{monitor_type}");
            let snmp = results[0]
                .snmp_response
                .as_ref()
                .ok_or("expected snmp_response")?;
            assert!(snmp.is_online);
            assert_eq!(snmp.oid_responses[0].value, json!("Core Firewall"));
        }

        let _ = stop_tx.send(());
        let _ = agent.await;
        Ok(())
    }

    #[tokio::test]
    async fn port_step_without_port_fails_with_node_message() -> TestResult {
        let exec = executor()?;
        let res = run_step(
            &exec,
            "Port",
            json!({
                "monitorDestination": { "_type": "Hostname", "value": "127.0.0.1" }
            }),
        )
        .await?;
        assert_eq!(res.is_online, Some(false));
        assert_eq!(res.response_time_in_ms, Some(0.0));
        assert_eq!(
            port_target("[2001:db8::1]", Some(443)),
            ("2001:db8::1".to_string(), Some(443))
        );
        assert_eq!(
            port_target("[2001:db8::1]:8443", Some(443)),
            ("2001:db8::1".to_string(), Some(8443))
        );
        assert_eq!(
            port_target("example.com:8443", Some(443)),
            ("example.com".to_string(), Some(8443))
        );
        assert_eq!(
            parse_host_port("2001:db8::1", 443),
            ("2001:db8::1".to_string(), 443)
        );
        assert_eq!(
            parse_host_port("[2001:db8::1]", 443),
            ("2001:db8::1".to_string(), 443)
        );
        assert_eq!(
            parse_host_port("https://[2001:db8::1]:8443/x", 443),
            ("2001:db8::1".to_string(), 8443)
        );
        // #21667: SSL URL with `http://` and no explicit port must keep default_port (443),
        // and DNS resolver `host:port` / `[ipv6]:port` splits cleanly.
        assert_eq!(
            parse_host_port("http://example.com", 443),
            ("example.com".to_string(), 443)
        );
        assert_eq!(
            parse_host_port("http://example.com:8443/path", 443),
            ("example.com".to_string(), 8443)
        );
        assert_eq!(
            parse_host_port("10.0.0.53:5353", 53),
            ("10.0.0.53".to_string(), 5353)
        );
        assert_eq!(parse_host_port("[::1]:5353", 53), ("::1".to_string(), 5353));

        // Missing configuration for Network Device / Domain / External Status Page leaves
        // is_online None (no verdict) with Node's exact sentences.
        let nd_missing = run_step(&exec, "Network Device", json!({})).await?;
        assert_eq!(nd_missing.is_online, None);
        assert_eq!(
            nd_missing.failure_cause,
            "Network Device configuration not available. The referenced device may have been deleted."
        );
        let dom_missing = run_step(&exec, "Domain", json!({})).await?;
        assert_eq!(dom_missing.is_online, None);
        assert_eq!(
            dom_missing.failure_cause,
            "Domain configuration not specified"
        );
        let sp_missing = run_step(&exec, "External Status Page", json!({})).await?;
        assert_eq!(sp_missing.is_online, None);
        assert_eq!(
            sp_missing.failure_cause,
            "External status page configuration not specified"
        );
        Ok(())
    }

    #[tokio::test]
    async fn failed_ping_ip_port_and_ntp_steps_run_real_traceroute() -> TestResult {
        let dir = tempfile::tempdir()?;
        let fake_traceroute = write_script(
            dir.path(),
            "traceroute",
            "#!/bin/sh\necho 'traceroute to 127.0.0.1 (127.0.0.1), 15 hops max'\necho ' 1  127.0.0.1  0.5 ms'\n",
        )?;
        fake_ping(dir.path(), "ping", PING_UNANSWERED, 1)?;
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let silent_ntp = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let ntp_port = silent_ntp.local_addr()?.port();

        let exec = executor()?
            .with_traceroute_program(fake_traceroute)
            .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(1)));

        // Failed Port step -> runs traceroute.
        let port_res = run_step(
            &exec,
            "Port",
            json!({
                "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": closed.port() }
            }),
        )
        .await?;
        assert_eq!(port_res.is_online, Some(false));
        let port_tr = port_res
            .network_path_trace
            .and_then(|t| t.trace_route)
            .ok_or("expected traceroute on failed Port step")?;
        assert!(port_tr.is_complete);
        assert_eq!(port_tr.total_hops, 1);

        // Failed Ping step -> runs traceroute.
        let ping_res = run_step(
            &exec,
            "Ping",
            json!({
                "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                "requestTimeoutInMs": 500
            }),
        )
        .await?;
        assert_eq!(ping_res.is_online, Some(false));
        let ping_tr = ping_res
            .network_path_trace
            .and_then(|t| t.trace_route)
            .ok_or("expected traceroute on failed Ping step")?;
        assert!(ping_tr.is_complete);

        // Failed IP step -> runs traceroute.
        let ip_res = run_step(
            &exec,
            "IP",
            json!({
                "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                "requestTimeoutInMs": 500
            }),
        )
        .await?;
        assert_eq!(ip_res.is_online, Some(false));
        let ip_tr = ip_res
            .network_path_trace
            .and_then(|t| t.trace_route)
            .ok_or("expected traceroute on failed IP step")?;
        assert!(ip_tr.is_complete);

        // Failed NTP step -> runs traceroute.
        let ntp_res = run_step(
            &exec,
            "NTP",
            json!({
                "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": ntp_port },
                "requestTimeoutInMs": 100
            }),
        )
        .await?;
        assert_eq!(ntp_res.is_online, Some(false));
        let ntp_tr = ntp_res
            .network_path_trace
            .and_then(|t| t.trace_route)
            .ok_or("expected traceroute on failed NTP step")?;
        assert!(ntp_tr.is_complete);
        Ok(())
    }

    #[tokio::test]
    async fn a_hosted_probe_never_dials_or_traceroutes_targets_it_refuses() -> TestResult {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::net::{TcpListener, UdpSocket};

        // Live local TCP & UDP sentinels prove refused checks never touch 127.0.0.1.
        let tcp_hits = Arc::new(AtomicUsize::new(0));
        let tcp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let tcp_port = tcp_listener.local_addr()?.port();
        let tcp_hits_bg = Arc::clone(&tcp_hits);
        let tcp_task = tokio::spawn(async move {
            while let Ok((_stream, _)) = tcp_listener.accept().await {
                tcp_hits_bg.fetch_add(1, Ordering::SeqCst);
            }
        });

        let udp_hits = Arc::new(AtomicUsize::new(0));
        let udp_sock = UdpSocket::bind("127.0.0.1:0").await?;
        let udp_port = udp_sock.local_addr()?.port();
        let udp_hits_bg = Arc::clone(&udp_hits);
        let udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            while udp_sock.recv_from(&mut buf).await.is_ok() {
                udp_hits_bg.fetch_add(1, Ordering::SeqCst);
            }
        });

        let ping_dir = tempfile::tempdir()?;
        fake_ping(ping_dir.path(), "ping", PING_ANSWERED, 0)?;

        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:9"),
            ("PROBE_ID", "probe-ssrf-strict"),
            ("PROBE_KEY", "a-strong-random-key-ssrf-strict"),
            ("REGISTER_PROBE_KEY", "reg-key-ssrf-strict"),
            ("BILLING_ENABLED", "true"),
            ("PROBE_ALLOW_PRIVATE_NETWORK_MONITORS", "false"),
            ("PROBE_HOLD_RESULTS_WHEN_OFFLINE", "false"),
            ("PROBE_MONITOR_RETRY_LIMIT", "0"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let expected_hint = cfg.private_network_refusal_hint();
        let strict_exec = MonitorExecutor::from_config(&cfg)
            .with_ping_program(PingProgram::in_dir(ping_dir.path(), Duration::from_secs(2)));

        // 1. Port monitor: loopback & RFC1918 refused without dialing or tracerouting.
        for (target_ip, expected_sub) in [
            ("127.0.0.1", "loopback address"),
            ("10.0.0.5", "private network address"),
            ("169.254.169.254", "link-local address"),
        ] {
            let res = run_step(
                &strict_exec,
                "Port",
                json!({
                    "monitorDestination": target_ip,
                    "monitorDestinationPort": tcp_port,
                    "requestTimeoutInMs": 1000
                }),
            )
            .await?;
            assert_eq!(res.is_online, Some(false), "Port {target_ip}");
            assert!(
                res.failure_cause.contains(expected_sub),
                "Port {target_ip}: {}",
                res.failure_cause
            );
            assert!(
                res.network_path_trace.is_none(),
                "Port {target_ip} must not traceroute on SSRF refusal"
            );
        }

        // 2. Ping & IP monitors: loopback & RFC1918 refused without spawning ping.
        for monitor_type in ["Ping", "IP"] {
            let res = run_step(
                &strict_exec,
                monitor_type,
                json!({
                    "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                    "requestTimeoutInMs": 1000
                }),
            )
            .await?;
            assert_eq!(res.is_online, Some(false), "{monitor_type}");
            assert!(
                res.failure_cause.contains("loopback address"),
                "{monitor_type}: {}",
                res.failure_cause
            );
            assert!(res.network_path_trace.is_none());
        }
        assert!(
            !ping_dir.path().join("ping.args").exists(),
            "ping binary must never be spawned for SSRF-refused targets"
        );

        // 3. SSL Certificate monitor: loopback & private IP refused without TCP connect.
        let ssl_res = run_step(
            &strict_exec,
            "SSL Certificate",
            json!({
                "monitorDestination": format!("https://127.0.0.1:{tcp_port}/"),
                "requestTimeoutInMs": 1000
            }),
        )
        .await?;
        assert_eq!(ssl_res.is_online, Some(false));
        assert!(
            ssl_res.failure_cause.contains("loopback address"),
            "{}",
            ssl_res.failure_cause
        );

        // 4. DNS monitor with custom loopback/private resolver: refused without UDP packet.
        let dns_res = run_step(
            &strict_exec,
            "DNS",
            json!({
                "dnsMonitor": {
                    "queryName": "example.com",
                    "hostname": "127.0.0.1",
                    "port": udp_port,
                    "retries": 0
                }
            }),
        )
        .await?;
        assert_eq!(dns_res.is_online, Some(false));
        assert!(
            dns_res.failure_cause.contains("loopback address"),
            "{}",
            dns_res.failure_cause
        );

        // 5. DNSSEC monitor with custom loopback resolver: refused without UDP packet.
        let dnssec_res = run_step(
            &strict_exec,
            "DNSSEC",
            json!({
                "dnssecMonitor": {
                    "domainName": "example.com",
                    "resolvers": [format!("127.0.0.1:{udp_port}")],
                    "retries": 0
                }
            }),
        )
        .await?;
        assert_eq!(dnssec_res.is_online, Some(false));
        assert!(
            dnssec_res.failure_cause.contains("loopback address"),
            "{}",
            dnssec_res.failure_cause
        );

        // 6. NTP monitor: loopback refused without UDP packet or traceroute.
        let ntp_res = run_step(
            &strict_exec,
            "NTP",
            json!({
                "monitorDestination": "127.0.0.1",
                "monitorDestinationPort": udp_port,
                "requestTimeoutInMs": 1000
            }),
        )
        .await?;
        assert_eq!(ntp_res.is_online, Some(false));
        assert!(
            ntp_res.failure_cause.contains("loopback address"),
            "{}",
            ntp_res.failure_cause
        );
        assert!(ntp_res.network_path_trace.is_none());

        // 7. SQL Query monitor: loopback & RFC1918 refused without TCP connect.
        let sql_res = run_step(
            &strict_exec,
            "SQL Query",
            json!({
                "sqlMonitor": {
                    "databaseType": "PostgreSQL",
                    "host": "127.0.0.1",
                    "port": tcp_port,
                    "database": "postgres",
                    "query": "SELECT 1"
                }
            }),
        )
        .await?;
        assert_eq!(sql_res.is_online, Some(false));
        assert!(
            sql_res.failure_cause.contains("loopback address"),
            "{}",
            sql_res.failure_cause
        );

        // 8. Database monitor: RFC1918 refused with private-network hint without TCP connect.
        let db_res = run_step(
            &strict_exec,
            "Database",
            json!({
                "databaseMonitor": {
                    "databaseType": "PostgreSQL",
                    "host": "10.0.0.5",
                    "port": tcp_port,
                    "database": "postgres"
                }
            }),
        )
        .await?;
        assert_eq!(db_res.is_online, Some(false));
        assert!(
            db_res.failure_cause.contains("private network address")
                && db_res.failure_cause.contains(expected_hint),
            "{}",
            db_res.failure_cause
        );

        // 9. SNMP / Network Device monitors: loopback refused without UDP packet.
        for monitor_type in ["SNMP", "Network Device"] {
            let snmp_res = run_step(
                &strict_exec,
                monitor_type,
                json!({
                    "snmpMonitor": {
                        "snmpVersion": "2c",
                        "hostname": "127.0.0.1",
                        "port": udp_port,
                        "communityString": "public",
                        "timeout": 1000,
                        "retries": 0
                    }
                }),
            )
            .await?;
            assert_eq!(snmp_res.is_online, Some(false), "{monitor_type}");
            assert!(
                snmp_res.failure_cause.contains("loopback address"),
                "{monitor_type}: {}",
                snmp_res.failure_cause
            );
        }

        // 10. Hostname resolving to RFC1918 via DNS is also refused under strict policy.
        //     Under `opaque_errors: true`, post-DNS private-IP refusals return the opaque
        //     error string (no private-network hint) so tenants cannot enumerate internal DNS.
        //     The probe itself is online: one that is not reports no failure at all.
        let site = serve(Router::new().fallback(|| async { "up" })).await?;
        let online = OnlineCheck::asking(vec![format!("http://{site}/")])
            .connecting(vec![("127.0.0.1".to_string(), site.port())]);
        let rebind_exec = strict_exec
            .clone()
            .with_online_check(online)
            .with_host_resolver(FakeResolver::answering(&[[10, 0, 0, 5].into()]));
        let rebind_port = run_step(
            &rebind_exec,
            "Port",
            json!({
                "monitorDestination": "rebind.evil.example",
                "monitorDestinationPort": tcp_port,
                "requestTimeoutInMs": 1000
            }),
        )
        .await?;
        assert_eq!(rebind_port.is_online, Some(false));
        assert_eq!(
            rebind_port.failure_cause, "Target could not be reached.",
            "post-DNS RFC1918 refusal under opaque_errors must stay opaque without private-network hint"
        );
        assert!(
            !rebind_port.failure_cause.contains(expected_hint),
            "post-DNS RFC1918 refusal under opaque_errors must not leak private-network hint"
        );

        // Verify ZERO packets or connections reached local TCP/UDP sentinels under strict policy.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(tcp_hits.load(Ordering::SeqCst), 0);
        assert_eq!(udp_hits.load(Ordering::SeqCst), 0);

        // 11. With private/loopback allowed (self-hosted probe / allowlist), Port connects cleanly.
        let allowed_exec = strict_exec.with_ssrf_policy(loopback_ssrf_policy());
        let ok_port = run_step(
            &allowed_exec,
            "Port",
            json!({
                "monitorDestination": "127.0.0.1",
                "monitorDestinationPort": tcp_port,
                "requestTimeoutInMs": 1000
            }),
        )
        .await?;
        assert_eq!(ok_port.is_online, Some(true), "{}", ok_port.failure_cause);

        tcp_task.abort();
        udp_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn a_named_instance_is_looked_up_by_its_server_s_name() -> TestResult {
        #[derive(Debug)]
        struct OneServer(Vec<IpAddr>);
        #[async_trait]
        impl HostResolver for OneServer {
            async fn lookup(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
                if host != "sql01.example.com" {
                    return Err(std::io::Error::other("no such host"));
                }
                Ok(self.0.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
            }
        }

        let server = sql::fakes::sql_server(sql::fakes::script(Vec::new())).await?;
        let port = server.addr.port();
        let browser = sql::fakes::sql_server_browser(6, "REPORTS", port).await?;
        let exec = executor()?
            .with_ssrf_policy(SsrfPolicy {
                allowlist: AllowlistEntry::parse("127.0.0.0/8").into_iter().collect(),
                ..SsrfPolicy::default()
            })
            .with_host_resolver(OneServer(vec![browser, server.addr.ip()]));
        let connection = json!({
            "databaseType": "Microsoft SQL Server",
            "host": "sql01.example.com\\REPORTS",
            "port": 1433,
            "databaseName": "app",
            "username": "monitor",
            "password": "secret",
            "query": "SELECT 1"
        });
        let query = json!({ "sqlMonitor": connection.clone() });
        let answered = run_step(&exec, "SQL Query", query).await?;
        assert_eq!(
            (answered.is_online, answered.failure_cause.as_str()),
            (Some(true), "")
        );
        let logins = || {
            let said = server.statements();
            said.iter()
                .filter(|said| said.starts_with("<connect>"))
                .count()
        };
        assert_eq!(logins(), 1);
        run_step(&exec, "Database", json!({ "databaseMonitor": connection })).await?;
        assert_eq!(logins(), 2);
        Ok(())
    }

    /// A database server may send its client on to another one. The check follows it to the hosts
    /// that a check may name, and to no other.
    #[tokio::test]
    async fn a_server_sends_a_check_on_only_to_where_checks_may_go() -> TestResult {
        let node = sql::fakes::sql_server(sql::fakes::script(Vec::new())).await?;
        let port = node.addr.port();
        for (onward, why) in [
            ("127.0.0.1", ""),
            ("127.0.0.2", "Monitor target host 127.0.0.2 is not allowed"),
        ] {
            let listener = sql::fakes::sql_server_sending_on(onward, port).await?;
            let exec = executor()?.with_ssrf_policy(SsrfPolicy {
                allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
                ..SsrfPolicy::default()
            });
            let connection = json!({
                "databaseType": "Microsoft SQL Server",
                "host": "127.0.0.1",
                "port": listener.addr.port(),
                "databaseName": "app",
                "username": "monitor",
                "password": "secret",
                "query": "SELECT 1"
            });
            for (monitor_type, step) in [
                ("SQL Query", json!({ "sqlMonitor": connection.clone() })),
                ("Database", json!({ "databaseMonitor": connection })),
            ] {
                node.received.lock().clear();
                let answered = run_step(&exec, monitor_type, step).await?;
                assert!(
                    answered.failure_cause.contains(why),
                    "{}",
                    answered.failure_cause
                );
                let is_followed = why.is_empty();
                assert_eq!(answered.is_online, Some(is_followed), "{monitor_type}");
                assert_eq!(!node.statements().is_empty(), is_followed, "{monitor_type}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn sql_and_database_monitors_pin_validated_ips_across_retries_blocking_dns_rebinding(
    ) -> TestResult {
        #[derive(Debug)]
        struct RebindingResolver {
            calls: Arc<AtomicUsize>,
            first: IpAddr,
            second: IpAddr,
        }
        #[async_trait]
        impl HostResolver for RebindingResolver {
            async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let ip = if n == 0 { self.first } else { self.second };
                Ok(vec![SocketAddr::new(ip, port)])
            }
        }

        // Bind a live sentinel on 127.0.0.1 (the rebound target) and find an unused port
        // on 127.0.0.2 (the initially approved IP, which is closed so attempt 1 fails and
        // retries after RETRY_PAUSE!).
        let rebound_listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = rebound_listener.local_addr()?.port();
        let rebound_hits = Arc::new(AtomicUsize::new(0));
        let rebound_hits_bg = Arc::clone(&rebound_hits);
        let rebound_srv = tokio::spawn(async move {
            while rebound_listener.accept().await.is_ok() {
                rebound_hits_bg.fetch_add(1, Ordering::SeqCst);
            }
        });

        let policy_allow_first_only = SsrfPolicy {
            allow_private_networks: false,
            opaque_errors: true,
            allowlist: AllowlistEntry::parse("127.0.0.2/32").into_iter().collect(),
            ..SsrfPolicy::default()
        };

        for engine in ["PostgreSQL", "MySQL", "Microsoft SQL Server"] {
            let calls = Arc::new(AtomicUsize::new(0));
            let exec = executor_with(&[("PROBE_MONITOR_RETRY_LIMIT", "1")])?
                .with_ssrf_policy(policy_allow_first_only.clone())
                .with_host_resolver(RebindingResolver {
                    calls: Arc::clone(&calls),
                    first: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
                    second: IpAddr::V4(Ipv4Addr::LOCALHOST),
                });

            // 1. SQL Query monitor with retries = 1 must resolve once and never touch 127.0.0.1.
            let sql_res = run_step(
                &exec,
                "SQL Query",
                json!({
                    "retries": 1,
                    "sqlMonitor": {
                        "databaseType": engine,
                        "host": "rebind-sql.invalid",
                        "port": port,
                        "databaseName": "app",
                        "username": "monitor",
                        "password": "secret",
                        "query": "SELECT 1",
                        "connectionTimeoutInMs": 300,
                        "statementTimeoutInMs": 300
                    }
                }),
            )
            .await?;
            assert_eq!(sql_res.is_online, Some(false), "engine={engine}");
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "SQL Query ({engine}) must resolve only once and reuse pinned IPs across retries"
            );
            assert_eq!(
                sql_res.total_attempts,
                Some(2),
                "SQL Query ({engine}) should have attempted initial + 1 retry against pinned IP"
            );

            // 2. Database monitor with retries = 1 must resolve once and never touch 127.0.0.1.
            calls.store(0, Ordering::SeqCst);
            let db_res = run_step(
                &exec,
                "Database",
                json!({
                    "retries": 1,
                    "databaseMonitor": {
                        "databaseType": engine,
                        "host": "rebind-db.invalid",
                        "port": port,
                        "databaseName": "app",
                        "username": "monitor",
                        "password": "secret",
                        "connectionTimeoutInMs": 300,
                        "statementTimeoutInMs": 300
                    }
                }),
            )
            .await?;
            assert_eq!(db_res.is_online, Some(false), "engine={engine}");
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "Database ({engine}) must resolve only once and reuse pinned IPs across retries"
            );
            assert_eq!(
                db_res.total_attempts,
                Some(2),
                "Database ({engine}) should have attempted initial + 1 retry against pinned IP"
            );
        }

        assert_eq!(
            rebound_hits.load(Ordering::SeqCst),
            0,
            "neither SQL Query nor Database monitors may dial a rebound IP on connect or retry"
        );
        rebound_srv.abort();
        Ok(())
    }

    #[tokio::test]
    async fn failed_port_ping_and_ntp_steps_pin_traceroute_ips_and_redact_private_hops(
    ) -> TestResult {
        #[derive(Debug)]
        struct RebindingResolver {
            calls: Arc<AtomicUsize>,
            first: IpAddr,
            second: IpAddr,
        }
        #[async_trait]
        impl HostResolver for RebindingResolver {
            async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let ip = if n == 0 { self.first } else { self.second };
                Ok(vec![SocketAddr::new(ip, port)])
            }
        }

        let dir = tempfile::tempdir()?;
        let args_log = dir.path().join("traceroute-args.log");
        let fake_traceroute = write_script(
            dir.path(),
            "traceroute",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\necho 'traceroute to 93.184.216.34 (93.184.216.34), 15 hops max'\necho ' 1  10.96.0.1  0.3 ms'\necho ' 2  172.16.0.1  0.9 ms'\necho ' 3  93.184.216.34  12.4 ms'\n",
                args_log.display()
            ),
        )?;
        fake_ping(dir.path(), "ping", PING_UNANSWERED, 1)?;
        let closed_port = std::net::TcpListener::bind("127.0.0.2:0")?
            .local_addr()?
            .port();
        let silent_ntp = UdpSocket::bind("127.0.0.2:0").await?;
        let ntp_port = silent_ntp.local_addr()?.port();

        // Global-probe strict policy (`allow_private_networks = false`), allowlisting ONLY
        // 127.0.0.2 as our simulated approved target IP; 169.254.169.254 is forbidden.
        let strict_policy = SsrfPolicy {
            allow_private_networks: false,
            opaque_errors: true,
            allowlist: AllowlistEntry::parse("127.0.0.2/32").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let exec = executor()?
            .with_ssrf_policy(strict_policy)
            .with_host_resolver(RebindingResolver {
                calls: Arc::clone(&calls),
                first: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
                second: IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            })
            .with_traceroute_program(fake_traceroute)
            .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(1)));

        for (monitor_type, step) in [
            (
                "Port",
                json!({
                    "monitorDestination": "rebind-trace.invalid",
                    "monitorDestinationPort": closed_port,
                    "requestTimeoutInMs": 500
                }),
            ),
            (
                "Ping",
                json!({
                    "monitorDestination": { "_type": "Hostname", "value": "rebind-trace.invalid" },
                    "requestTimeoutInMs": 500
                }),
            ),
            (
                "NTP",
                json!({
                    "monitorDestination": "rebind-trace.invalid",
                    "monitorDestinationPort": ntp_port,
                    "requestTimeoutInMs": 150
                }),
            ),
        ] {
            calls.store(0, Ordering::SeqCst);
            let res = run_step(&exec, monitor_type, step).await?;
            assert_eq!(res.is_online, Some(false), "{monitor_type}");
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "failed {monitor_type} check must not perform a second DNS lookup for traceroute"
            );
            let trace = res
                .network_path_trace
                .ok_or("expected network_path_trace on failed check")?;
            let dns = trace.dns_lookup.ok_or("expected dns_lookup")?;
            assert_eq!(
                dns.resolved_addresses,
                vec!["127.0.0.2".to_string()],
                "{monitor_type} must keep only the pinned validated IP"
            );
            let tr = trace.trace_route.ok_or("expected trace_route")?;
            assert_eq!(tr.hops.len(), 3);
            assert_eq!(
                tr.hops[0].address, None,
                "private hop 10.96.0.1 must be redacted on global probe ({monitor_type})"
            );
            assert_eq!(
                tr.hops[1].address, None,
                "private hop 172.16.0.1 must be redacted on global probe ({monitor_type})"
            );
            assert_eq!(
                tr.hops[2].address.as_deref(),
                Some("93.184.216.34"),
                "public destination hop must be preserved ({monitor_type})"
            );
        }

        let invoked_args = std::fs::read_to_string(&args_log)?;
        assert_eq!(invoked_args.lines().count(), 3);
        for line in invoked_args.lines() {
            assert_eq!(
                line, "-n -m 20 -w 3 127.0.0.2",
                "traceroute must only be called with pinned IP"
            );
            assert!(
                !line.contains("169.254.169.254") && !line.contains("rebind-trace.invalid"),
                "traceroute must never receive rebound IP or raw hostname: {line}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn ssl_step_through_proxy_pins_connect_to_approved_ip_against_dns_rebinding() -> TestResult
    {
        #[derive(Debug)]
        struct RebindingResolver {
            calls: Arc<AtomicUsize>,
            first: IpAddr,
            second: IpAddr,
        }
        #[async_trait]
        impl HostResolver for RebindingResolver {
            async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let ip = if n == 0 { self.first } else { self.second };
                Ok(vec![SocketAddr::new(ip, port)])
            }
        }

        let ca = TestCa::new()?;
        let (cert, key) = ca.issue(
            "rebind-ssl",
            "/CN=rebind-ssl.invalid/O=OneUptime Test",
            "basicConstraints=CA:FALSE\nkeyUsage=digitalSignature\n\
             extendedKeyUsage=serverAuth\nsubjectAltName=DNS:rebind-ssl.invalid\n",
        )?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let tls_port = listener.local_addr()?.port();
        let tls_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![rustls::pki_types::CertificateDer::from(cert)], key)?;
        let acceptor = TlsAcceptor::from(Arc::new(tls_cfg));
        let tls_srv = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let _ = acceptor.accept(stream).await;
            Ok::<(), std::io::Error>(())
        });

        let proxy = FakeProxy::start(
            SocketAddr::from(([127, 0, 0, 1], tls_port)),
            ProxyAnswer::Opens,
            None,
        )
        .await?;
        let ca_dir = tempfile::tempdir()?;
        let ca_path = ca_dir.path().join("ca.pem");
        std::fs::write(&ca_path, ca.pem())?;
        let strict_policy = SsrfPolicy {
            allow_private_networks: false,
            opaque_errors: true,
            allowlist: AllowlistEntry::parse("127.0.0.2/32").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let exec = executor_with(&[
            ("HTTPS_PROXY_URL", proxy.url.as_str()),
            ("NODE_EXTRA_CA_CERTS", &ca_path.display().to_string()),
        ])?
        .with_ssrf_policy(strict_policy)
        .with_host_resolver(RebindingResolver {
            calls: Arc::clone(&calls),
            first: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
            second: IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        });

        let res = run_step(
            &exec,
            "SSL Certificate",
            json!({ "monitorDestination": format!("https://rebind-ssl.invalid:{tls_port}") }),
        )
        .await?;

        let _ = tls_srv.await;
        assert_eq!(res.is_online, Some(true), "{}", res.failure_cause);
        assert_eq!(
            res.ssl_response
                .as_ref()
                .and_then(|s| s.is_valid_certificate),
            Some(true)
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "SSL step must resolve once during SSRF validation and reuse pinned IP through proxy"
        );
        let connects: Vec<String> = proxy
            .requests()
            .iter()
            .map(|head| head.lines().next().unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            connects,
            [format!("CONNECT 127.0.0.2:{tls_port} HTTP/1.1")],
            "SSL proxy tunnel must CONNECT to approved IP, not rebind-ssl.invalid"
        );
        Ok(())
    }

    /// A probe as it is started with `settings`, which finds names with `resolver`.
    fn probe_started_with(
        settings: &[(&str, &str)],
        resolver: impl HostResolver + 'static,
    ) -> Result<MonitorExecutor, crate::test_support::BoxError> {
        let mut env = vec![
            ("ONEUPTIME_URL", "http://127.0.0.1:3002"),
            ("PROBE_ID", "probe-exec"),
            ("PROBE_KEY", "a-valid-random-key-for-executor"),
            ("PROBE_MONITOR_RETRY_LIMIT", "0"),
        ];
        env.extend_from_slice(settings);
        let cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env), None)?;
        Ok(MonitorExecutor::from_config(&cfg).with_host_resolver(resolver))
    }

    /// What a probe that comes with OneUptime is started with, beside its own name and key: it
    /// registers itself, and every project of the installation can use it.
    const BUNDLED: (&str, &str) = ("REGISTER_PROBE_KEY", "a-long-random-register-probe-key-123");

    /// A probe of OneUptime's own cloud, which projects that do not trust each other share.
    const HOSTED: [(&str, &str); 2] = [BUNDLED, ("BILLING_ENABLED", "true")];

    /// A step of every check that is not an HTTP one, each of a target named `host`.
    fn steps_of_a_target_named(host: &str) -> Vec<(&'static str, Value)> {
        let database = json!({
            "databaseType": "PostgreSQL",
            "host": host,
            "port": 5432,
            "databaseName": "app",
            "username": "monitor",
            "password": "secret",
            "query": "SELECT 1",
            "connectionTimeoutInMs": 100,
            "statementTimeoutInMs": 100
        });
        let snmp = json!({
            "hostname": host,
            "port": 161,
            "snmpVersion": "v2c",
            "communityString": "public",
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
        });
        let mut steps = vec![
            (
                "Port",
                json!({ "monitorDestination": host, "monitorDestinationPort": 443 }),
            ),
            (
                "Ping",
                json!({ "monitorDestination": { "_type": "Hostname", "value": host } }),
            ),
            (
                "SSL Certificate",
                json!({ "monitorDestination": format!("https://{host}") }),
            ),
            ("NTP", json!({ "monitorDestination": host })),
            (
                "DNS",
                json!({ "dnsMonitor": { "queryName": "example.com", "hostname": host } }),
            ),
            (
                "DNSSEC",
                json!({ "dnssecMonitor": { "domainName": "example.com", "resolvers": [host] } }),
            ),
            ("SQL Query", json!({ "sqlMonitor": database.clone() })),
            ("Database", json!({ "databaseMonitor": database })),
            ("SNMP", json!({ "snmpMonitor": snmp.clone() })),
            ("Network Device", json!({ "snmpMonitor": snmp })),
        ];
        for (_, step) in &mut steps {
            step["requestTimeoutInMs"] = json!(100);
        }
        steps
    }

    /// The reasons a name gives no address that a probe may connect to.
    fn names_without_a_usable_address() -> Vec<(&'static str, FakeResolver)> {
        vec![
            (
                "an address of a private network",
                FakeResolver::answering(&[[10, 0, 0, 5].into()]),
            ),
            (
                "the cloud's metadata service",
                FakeResolver::answering(&[[169, 254, 169, 254].into()]),
            ),
            (
                "a public address and a private one",
                FakeResolver::answering(&[[93, 184, 216, 34].into(), [10, 0, 0, 5].into()]),
            ),
            ("no such name", FakeResolver::failing("no such host")),
            ("no addresses", FakeResolver::answering(&[])),
            ("no answer in time", FakeResolver::hanging()),
        ]
    }

    /// Issue #16889. Whoever can add a monitor to a probe OneUptime hosts, anyone who signs up,
    /// could otherwise list the names of the network it is in: one check for each guess.
    #[tokio::test]
    async fn a_hosted_probe_s_result_does_not_say_whether_a_name_exists() -> TestResult {
        let site = serve(axum::Router::new().fallback(|| async { "up" })).await?;
        let online = OnlineCheck::asking(vec![format!("http://{site}/")])
            .connecting(vec![("127.0.0.1".to_string(), site.port())]);
        let mut results: BTreeMap<&str, (Value, &str)> = BTreeMap::new();
        for (reason, resolver) in names_without_a_usable_address() {
            let exec = probe_started_with(&HOSTED, resolver)?;
            let online_exec = exec.clone().with_online_check(online.clone());
            let offline_exec = exec.with_online_check(offline_check()?);
            for (monitor_type, step) in steps_of_a_target_named("db.corp.example") {
                let result = run_step(&online_exec, monitor_type, step.clone()).await?;
                let mut result = serde_json::to_value(result)?;
                result["monitoredAt"] = Value::Null;
                assert_eq!(result["isOnline"], json!(false), "{monitor_type}: {reason}");
                assert_eq!(
                    result["failureCause"], "Target could not be reached.",
                    "{monitor_type}: {reason}"
                );
                let (first, first_reason) = results
                    .entry(monitor_type)
                    .or_insert_with(|| (result.clone(), reason));
                assert_eq!(result, *first, "{monitor_type}: {reason}, {first_reason}");

                // Nor does it show in whether there is a result: a probe that is itself offline
                // has none.
                let reported = run_step(&offline_exec, monitor_type, step).await.is_ok();
                assert!(!reported, "{monitor_type}: {reason}");
            }
        }
        Ok(())
    }

    /// Issue #16889: a poll or a diagnostic of a network device tells as little.
    #[tokio::test]
    async fn a_hosted_probe_s_device_diagnostics_do_not_say_whether_a_name_exists() -> TestResult {
        let host = "switch.corp.example";
        let snmp = json!({
            "hostname": host,
            "port": 161,
            "snmpVersion": "v2c",
            "communityString": "public",
            "timeout": 100,
            "retries": 0
        });
        let mut first: Option<Vec<Value>> = None;
        for (reason, resolver) in names_without_a_usable_address() {
            let exec = probe_started_with(&HOSTED, resolver)?;
            let mut said = Vec::new();
            for diagnostic in ["Ping", "Traceroute", "SNMP Walk"] {
                let job = json!({
                    "id": "diag-1",
                    "diagnosticType": diagnostic,
                    "hostname": host,
                    "timeoutInMs": 500,
                    "snmpMonitor": snmp.clone(),
                    "snmpWalk": { "rootOid": "1.3.6.1.2.1.1" }
                });
                let answer = run_network_device_diagnostic(&exec, &job)
                    .await
                    .ok_or("no answer")?;
                assert_eq!(answer["status"], "Failed", "{diagnostic}: {reason}");
                assert_eq!(
                    answer["statusMessage"], "Target could not be reached.",
                    "{diagnostic}: {reason}"
                );
                said.push(answer);
            }
            let device: DevicePollConfig = serde_json::from_value(json!({
                "networkDeviceId": "device-1",
                "hostname": host,
                "pollMode": "snmp",
                "snmpMonitor": snmp.clone()
            }))?;
            let poll = poll_network_device(&exec, &device).await.ok_or("no poll")?;
            let mut poll = serde_json::to_value(poll)?;
            poll["monitoredAt"] = Value::Null;
            said.push(poll);
            assert_eq!(first.get_or_insert_with(|| said.clone()), &said, "{reason}");
        }
        Ok(())
    }

    /// Any other probe says what is wrong: it is in the network of the people who read it.
    #[tokio::test]
    async fn a_probe_that_is_not_hosted_says_why_it_could_not_reach_a_name() -> TestResult {
        for (monitor_type, step) in steps_of_a_target_named("db.corp.example") {
            let unresolved = match monitor_type {
                "Port" => "no such host",
                "Ping" => "This probe could not resolve db.corp.example: ping: db.corp.example: Name or service not known",
                "SSL Certificate" => "Cannot Find Host.",
                "NTP" => "Could not resolve db.corp.example (ENOTFOUND).",
                "DNS" => "Could not resolve DNS server 'db.corp.example'",
                "DNSSEC" => "Could not resolve DNSSEC resolver 'db.corp.example'",
                _ => "Could not resolve 'db.corp.example'",
            };
            for settings in [&[BUNDLED][..], &[]] {
                let exec = probe_started_with(settings, FakeResolver::failing("no such host"))?;
                let result = run_step(&exec, monitor_type, step.clone()).await?;
                assert_eq!(result.is_online, Some(false), "{monitor_type}");
                assert!(
                    result.failure_cause.contains(unresolved),
                    "{monitor_type}: {}",
                    result.failure_cause
                );
            }
        }
        Ok(())
    }

    /// Who owns a domain chooses the addresses of its nameservers (issue #16889), which are in
    /// its own network where a company looks its names up there.
    #[tokio::test]
    async fn only_a_hosted_probe_asks_no_nameservers_in_a_private_network() -> TestResult {
        for ip in [[10, 0, 0, 5], [169, 254, 169, 254]] {
            let ip: IpAddr = ip.into();
            let found = Ok(vec![SocketAddr::new(ip, 53)]);
            let hidden = Err(OPAQUE_TARGET_FAILURE.to_string());
            for (settings, answer) in [
                (&[BUNDLED][..], found.clone()),
                (&[], found),
                (&HOSTED, hidden),
            ] {
                let exec = probe_started_with(settings, FakeResolver::answering(&[ip]))?;
                let looked_up = exec
                    .target_resolver(None)
                    .lookup("ns1.example.com", 53)
                    .await;
                assert_eq!(looked_up.map_err(|error| error.to_string()), answer);
            }
        }
        Ok(())
    }

    /// Fails the first `failures` lookups of a name, then gives `answer`.
    #[derive(Debug)]
    struct AnsweringLate {
        failures: usize,
        answer: IpAddr,
        lookups: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl HostResolver for AnsweringLate {
        async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
            if self.lookups.fetch_add(1, Ordering::SeqCst) < self.failures {
                return Err(std::io::Error::other("no such host"));
            }
            Ok(vec![SocketAddr::new(self.answer, port)])
        }
    }

    /// Issues #16882 and #16889. A name whose first lookup failed is looked up again by the
    /// check, or by the proxy it goes through: that answer is held to the policy as well.
    #[tokio::test]
    async fn a_name_that_did_not_resolve_at_first_is_not_connected_to_unchecked() -> TestResult {
        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&connections);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(async move {
            while listener.accept().await.is_ok() {
                accepted.fetch_add(1, Ordering::SeqCst);
            }
        });
        let upstream = SocketAddr::from(([127, 0, 0, 1], port));
        let proxy = FakeProxy::start(upstream, ProxyAnswer::Opens, None).await?;
        let dir = tempfile::tempdir()?;
        let pinged = dir.path().join("pinged");
        write_script(
            dir.path(),
            "ping",
            &format!("echo \"$*\" >> '{}'\n", pinged.display()),
        )?;

        for retries in ["0", "1"] {
            for through_proxy in [false, true] {
                for (monitor_type, mut step) in steps_of_a_target_named("rebind.example") {
                    if monitor_type == "SSL Certificate" {
                        step["monitorDestination"] =
                            json!(format!("https://rebind.example:{port}"));
                    } else {
                        step["monitorDestinationPort"] = json!(port);
                    }
                    let lookups = Arc::new(AtomicUsize::new(0));
                    let mut settings = vec![("PROBE_MONITOR_RETRY_LIMIT", retries)];
                    if through_proxy {
                        settings.push(("HTTPS_PROXY_URL", proxy.url.as_str()));
                    }
                    let exec = probe_started_with(
                        &settings,
                        AnsweringLate {
                            failures: 1,
                            answer: [127, 0, 0, 1].into(),
                            lookups: Arc::clone(&lookups),
                        },
                    )?
                    .with_ssrf_policy(SsrfPolicy::default())
                    .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(1)));
                    let result = run_step(&exec, monitor_type, step).await?;
                    assert_eq!(result.is_online, Some(false), "{monitor_type}");
                    assert!(
                        retries == "0" || result.failure_cause.contains("loopback address"),
                        "{monitor_type}: {}",
                        result.failure_cause
                    );
                }
            }
        }

        assert_eq!(connections.load(Ordering::SeqCst), 0);
        assert_eq!(proxy.requests(), Vec::<String>::new());
        assert!(!pinged.exists(), "{:?}", std::fs::read_to_string(&pinged));
        server.abort();
        Ok(())
    }

    /// A lookup of a DNS server's name that failed once is not a name that is offline.
    #[tokio::test]
    async fn a_dns_server_s_name_is_looked_up_again_on_each_retry() -> TestResult {
        let server = FakeDns::start(answer_with_an_address).await?;
        for (failures, is_found) in [(1, true), (5, false)] {
            let lookups = Arc::new(AtomicUsize::new(0));
            let exec = executor()?.with_host_resolver(AnsweringLate {
                failures,
                answer: server.address.ip(),
                lookups: Arc::clone(&lookups),
            });
            let step = json!({ "dnsMonitor": {
                "queryName": "example.com",
                "hostname": "ns1.example.com",
                "port": server.address.port(),
                "retries": 1,
            } });
            let res = run_step(&exec, "DNS", step).await?;
            assert_eq!(res.is_online, Some(is_found), "{}", res.failure_cause);
            assert_eq!(lookups.swap(0, Ordering::SeqCst), 2);

            let cfg = json!({ "resolvers": ["dns.example"] });
            let resolvers = exec.resolve_dnssec_resolvers(&cfg, Duration::from_secs(5), 1);
            assert_eq!(resolvers.await.is_ok(), is_found);
            assert_eq!(lookups.load(Ordering::SeqCst), 2);
        }
        Ok(())
    }

    /// A lookup that failed once is not a monitor that is down, on any probe.
    #[tokio::test]
    async fn a_name_is_looked_up_again_on_each_retry() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(async move { while listener.accept().await.is_ok() {} });
        let step = json!({
            "monitorDestination": "app.example",
            "monitorDestinationPort": port,
            "requestTimeoutInMs": 500
        });
        let run = |opaque_errors: bool, failures: usize| {
            let step = step.clone();
            async move {
                let exec = executor_with(&[("PROBE_MONITOR_RETRY_LIMIT", "1")])?
                    .with_ssrf_policy(SsrfPolicy {
                        opaque_errors,
                        ..loopback_ssrf_policy()
                    })
                    .with_host_resolver(AnsweringLate {
                        failures,
                        answer: [127, 0, 0, 1].into(),
                        lookups: Arc::default(),
                    });
                run_step(&exec, "Port", step).await
            }
        };
        for opaque_errors in [false, true] {
            let up = run(opaque_errors, 1).await?;
            assert_eq!(up.is_online, Some(true), "{}", up.failure_cause);
            assert_eq!(run(opaque_errors, 5).await?.is_online, Some(false));
        }
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn device_reachability_refusal_path_trace_refusal_and_missing_ping_binary() -> TestResult
    {
        let (reach, ping_resp) = device_reachability_refused("target forbidden".to_string());
        assert!(!reach.is_online);
        assert_eq!(reach.packet_loss_percent, Some(100.0));
        assert_eq!(reach.failure_cause.as_deref(), Some("target forbidden"));
        assert_eq!(
            ping_resp.and_then(|p| p.failure_cause).as_deref(),
            Some("target forbidden")
        );

        let trace = path_trace_refused("169.254.169.254", "metadata blocked".to_string());
        assert_eq!(
            trace
                .trace_route
                .as_ref()
                .and_then(|t| t.failure_message.as_deref()),
            Some("metadata blocked")
        );

        let exec = executor()?
            .with_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                ..SsrfPolicy::default()
            })
            .with_ping_program(PingProgram::in_dir(
                &PathBuf::from("/nonexistent-oneuptime-ping-dir"),
                Duration::from_secs(1),
            ));
        let (missing_reach, missing_ping) = exec
            .check_device_reachability_pinned(
                "10.0.0.1",
                &[IpAddr::from([10, 0, 0, 1])],
                Duration::from_secs(1),
                Echoes::OF_A_CHECK,
                0,
            )
            .await;
        assert!(!missing_reach.is_online);
        assert!(
            missing_reach
                .failure_cause
                .as_deref()
                .is_some_and(|msg| msg.contains("error while executing the ping program")),
            "unexpected failure_cause: {:?}",
            missing_reach.failure_cause
        );
        assert!(missing_ping.is_none());
        Ok(())
    }
}
