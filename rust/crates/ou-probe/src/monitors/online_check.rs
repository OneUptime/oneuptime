//! Whether this probe can reach the internet at all, asked before a failed check is
//! reported (`packages/Probe/Utils/OnlineCheck.ts`): when it cannot, the check says nothing
//! about the monitor, and the TS probe reported no result for it.
//!
//! On OneUptime's cloud (`BILLING_ENABLED`) the probe asks well-known sites in turn until one
//! answers. A positive answer is kept for 15 seconds, a negative one never, and checks that
//! fail at the same time share one round of asking. A self-hosted probe reports every failed
//! check but the scheduled ones of public addresses while it has lost the internet access it
//! had, which it learns by asking the same sites over HTTPS (`ProbeEgress`).
//!
//! `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false` turns all of it off, for a probe on a network
//! that is kept off the internet: it asks no site, and reports every failed check.

use crate::monitors::network::check_port;
use crate::monitors::ping::{
    ping_reference_site, PingProgram, DEFAULT_PING_RETRIES, DEFAULT_PING_TIMEOUT,
};
use crate::monitors::probe_egress::{EgressReport, ProbeEgress, ReferenceSitesVerdict};
use crate::monitors::website_api::{
    execute_http_monitor, HttpMonitorRequestConfig, RESPONSE_TOO_LARGE,
};
use crate::outbound_proxy::ProbeProxy;
use crate::trusted_ca::TrustedCas;
use chrono::Utc;
use futures::future::{BoxFuture, FutureExt, Shared};
use ou_http_kit::SsrfPolicy;
use ou_runtime::faults;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, MissedTickBehavior};

/// The sites asked, in order (`REFERENCE_DOMAINS`).
const REFERENCE_DOMAINS: [&str; 5] = [
    "google.com",
    "facebook.com",
    "microsoft.com",
    "youtube.com",
    "apple.com",
];

/// How long a positive answer stands (`ONLINE_CHECK_POSITIVE_TTL_IN_MS`).
const POSITIVE_TTL: Duration = Duration::from_secs(15);

/// How long a round of asking still running is shared (`ONLINE_CHECK_MAX_SHARING_AGE_IN_MS`).
const MAX_SHARING_AGE: Duration = Duration::from_secs(5 * 60);

/// How the TS probe's Website monitor asked a site when none of its options were set: five
/// seconds an attempt, four retries (a second apart, as every Website check's).
const REFERENCE_TIMEOUT: Duration = Duration::from_secs(5);
const REFERENCE_RETRIES: u32 = 4;

/// The port a port round connects to on each site, and how the TS probe's Port monitor
/// connected to it when none of its options were set: five seconds an attempt, four retries.
const REFERENCE_PORT: u16 = 80;
const REFERENCE_PORT_TIMEOUT: Duration = Duration::from_secs(5);
const REFERENCE_PORT_RETRIES: u32 = 4;

/// What a failed check of a monitor type asks the reference sites with. Each is asked and
/// remembered on its own: reaching the sites one way does not prove the others work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum OnlineCheckProtocol {
    /// An HTTPS request (`canProbeMonitorWebsiteMonitors`).
    Website,
    /// A ping (`canProbeMonitorPingMonitors`).
    Ping,
    /// A TCP connection to port 80 (`canProbeMonitorPortMonitors`).
    Port,
}

/// The sites asked and how.
#[derive(Debug, Clone)]
struct ReferenceSites {
    /// The pages a website round fetches.
    websites: Vec<String>,
    /// The policy the website requests follow.
    ssrf_policy: SsrfPolicy,
    /// The certificate authorities of your own they trust beside the public ones.
    trusted_cas: TrustedCas,
    /// The proxy they go through.
    proxy: ProbeProxy,
    /// The time an attempt at a site may take.
    timeout: Duration,
    /// The retries a site gets after its first attempt.
    retries: u32,
    /// The hosts a ping round pings.
    pings: Vec<String>,
    /// What it pings them with.
    ping_program: PingProgram,
    /// The reply wait and the retries a pinged host gets: a Ping monitor's when its step
    /// sets none.
    ping_timeout: Duration,
    ping_retries: u32,
    /// The hosts and ports a port round connects to.
    ports: Vec<(String, u16)>,
    /// The time a connection may take, and the retries a site gets.
    port_timeout: Duration,
    port_retries: u32,
}

/// A round of asking still running, shared by the checks that wait for it.
struct RoundInProgress {
    started_at: Instant,
    id: u64,
    verdict: Shared<BoxFuture<'static, Option<ReferenceSitesVerdict>>>,
}

/// What is known for a protocol.
#[derive(Default)]
struct ProtocolState {
    last_online_at: Option<Instant>,
    in_progress: Option<RoundInProgress>,
}

/// What is known, by protocol, and how far tests moved the check's clock on.
#[derive(Default)]
struct Book {
    protocols: HashMap<OnlineCheckProtocol, ProtocolState>,
    /// Zero outside tests.
    skew: Duration,
}

impl Book {
    fn now(&self) -> Instant {
        Instant::now() + self.skew
    }
}

type SharedBook = Arc<Mutex<Book>>;

/// Asks whether this probe is online (shared by every clone).
#[derive(Clone)]
pub(crate) struct OnlineCheck {
    reference_sites: Arc<ReferenceSites>,
    /// Whether every failed check asks the sites: on OneUptime's cloud. A self-hosted probe
    /// asks them only for what `egress` holds.
    on_cloud: bool,
    /// Whether any site is asked at all (`PROBE_INTERNET_ACCESS_CHECK_ENABLED`).
    is_enabled: bool,
    egress: ProbeEgress,
    book: SharedBook,
    next_round: Arc<AtomicU64>,
}

impl std::fmt::Debug for OnlineCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnlineCheck")
            .field("reference_sites", &self.reference_sites)
            .field("on_cloud", &self.on_cloud)
            .field("is_enabled", &self.is_enabled)
            .finish_non_exhaustive()
    }
}

impl OnlineCheck {
    /// The check a probe runs: asking the reference sites for every failed check on
    /// OneUptime's cloud (`billing_enabled`), and on a self-hosted probe only while it holds
    /// the failed checks of public addresses (`holds_results`).
    pub(crate) fn new(billing_enabled: bool, holds_results: bool, ssrf_policy: SsrfPolicy) -> Self {
        let sites = ReferenceSites {
            websites: REFERENCE_DOMAINS
                .iter()
                .map(|domain| format!("https://{domain}"))
                .collect(),
            ssrf_policy,
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            timeout: REFERENCE_TIMEOUT,
            retries: REFERENCE_RETRIES,
            pings: REFERENCE_DOMAINS.iter().map(ToString::to_string).collect(),
            ping_program: PingProgram::default(),
            ping_timeout: DEFAULT_PING_TIMEOUT,
            ping_retries: DEFAULT_PING_RETRIES,
            ports: REFERENCE_DOMAINS
                .iter()
                .map(|domain| (domain.to_string(), REFERENCE_PORT))
                .collect(),
            port_timeout: REFERENCE_PORT_TIMEOUT,
            port_retries: REFERENCE_PORT_RETRIES,
        };
        Self::with_sites(sites, billing_enabled, ProbeEgress::new(holds_results))
    }

    /// This check, its website requests trusting `trusted_cas` beside the public certificate
    /// authorities.
    pub(crate) fn with_trusted_cas(mut self, trusted_cas: TrustedCas) -> Self {
        Arc::make_mut(&mut self.reference_sites).trusted_cas = trusted_cas;
        self
    }

    /// This check, its website requests going through `proxy`, as the Node probe's went.
    pub(crate) fn with_proxy(mut self, proxy: ProbeProxy) -> Self {
        Arc::make_mut(&mut self.reference_sites).proxy = proxy;
        self
    }

    /// This check, asking no site and reporting every failed check unless `is_enabled`
    /// (`PROBE_INTERNET_ACCESS_CHECK_ENABLED`).
    pub(crate) fn with_enabled(mut self, is_enabled: bool) -> Self {
        self.is_enabled = is_enabled;
        self
    }

    /// Whether this probe asks sites on the internet whether it is online itself.
    pub(crate) fn is_enabled(&self) -> bool {
        self.is_enabled
    }

    fn with_sites(reference_sites: ReferenceSites, on_cloud: bool, egress: ProbeEgress) -> Self {
        Self {
            reference_sites: Arc::new(reference_sites),
            on_cloud,
            is_enabled: true,
            egress,
            book: SharedBook::default(),
            next_round: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Asking `websites` (local fakes in tests), one attempt each.
    #[cfg(test)]
    fn test_sites(websites: Vec<String>) -> ReferenceSites {
        ReferenceSites {
            websites,
            ssrf_policy: crate::test_support::loopback_ssrf_policy(),
            trusted_cas: TrustedCas::default(),
            proxy: ProbeProxy::default(),
            timeout: Duration::from_secs(2),
            retries: 0,
            pings: Vec::new(),
            ping_program: PingProgram::default(),
            ping_timeout: Duration::from_secs(1),
            ping_retries: 0,
            ports: Vec::new(),
            port_timeout: Duration::from_secs(1),
            port_retries: 0,
        }
    }

    /// A cloud probe's check asking `websites` (local fakes in tests), one attempt each.
    #[cfg(test)]
    pub(crate) fn asking(websites: Vec<String>) -> Self {
        Self::with_sites(Self::test_sites(websites), true, ProbeEgress::new(true))
    }

    /// A self-hosted probe's check holding results, asking `websites` (local fakes in tests)
    /// whether it reaches the internet and looking names up with `resolver`.
    #[cfg(test)]
    pub(crate) fn self_hosted_asking(
        websites: Vec<String>,
        resolver: impl crate::monitors::network::HostResolver + 'static,
    ) -> Self {
        let egress = ProbeEgress::resolving_with(true, Arc::new(resolver));
        Self::with_sites(Self::test_sites(websites), false, egress)
    }

    /// This check, its ping rounds pinging `hosts` with `program` (fakes in tests).
    #[cfg(test)]
    pub(crate) fn pinging(self, hosts: Vec<String>, program: PingProgram) -> Self {
        let sites = ReferenceSites {
            pings: hosts,
            ping_program: program,
            ..(*self.reference_sites).clone()
        };
        Self::with_sites(sites, self.on_cloud, self.egress).with_enabled(self.is_enabled)
    }

    /// This check, its port rounds connecting to `ports` (local listeners in tests).
    #[cfg(test)]
    pub(crate) fn connecting(self, ports: Vec<(String, u16)>) -> Self {
        let sites = ReferenceSites {
            ports,
            ..(*self.reference_sites).clone()
        };
        Self::with_sites(sites, self.on_cloud, self.egress).with_enabled(self.is_enabled)
    }

    /// What this probe knows of its internet access (in tests, to say it reached it).
    #[cfg(test)]
    pub(crate) fn egress(&self) -> &ProbeEgress {
        &self.egress
    }

    /// Whether a failed Website-like check (SQL, Database, DNS) is to be reported.
    pub(crate) async fn can_probe_website_monitors(&self) -> bool {
        self.check(OnlineCheckProtocol::Website).await
    }

    /// Whether a failed Ping or IP check is to be reported.
    pub(crate) async fn can_probe_ping_monitors(&self) -> bool {
        self.check(OnlineCheckProtocol::Ping).await
    }

    /// Whether a failed Port or NTP check is to be reported.
    pub(crate) async fn can_probe_port_monitors(&self) -> bool {
        self.check(OnlineCheckProtocol::Port).await
    }

    async fn check(&self, protocol: OnlineCheckProtocol) -> bool {
        if !self.is_enabled {
            return true;
        }
        if self.on_cloud {
            let verdict = self.ask_references(protocol).await;
            return verdict.is_none_or(|verdict| verdict.is_online);
        }
        // The sites are asked outside the check that failed (`outsideAnyCheck`): the time left
        // to it does not cut their attempts short.
        let asking = self.clone();
        let ask_websites = || async move {
            tokio::spawn(async move { asking.check_website_references().await })
                .await
                .ok()
                .flatten()
        };
        self.egress.can_report_failed_check(ask_websites).await
    }

    /// Whether a reference site answers a request (`checkWebsiteReferences`), and why none
    /// did. `None` when they are not asked, or an error in the probe's own code ended the
    /// asking.
    pub(crate) async fn check_website_references(&self) -> Option<ReferenceSitesVerdict> {
        self.ask_references(OnlineCheckProtocol::Website).await
    }

    /// Asks the reference sites whether this probe reaches the internet as it starts and
    /// every `interval` after (`ProbeEgress.start`). Runs until dropped, or ends at once when
    /// the check is turned off.
    pub(crate) async fn watch_egress(&self, interval: Duration) {
        if !self.is_enabled {
            tracing::info!(
                "This probe does not check whether it reaches the internet \
                 (PROBE_INTERNET_ACCESS_CHECK_ENABLED=false): it asks no site on it, and reports \
                 every failed check as it is."
            );
            return;
        }
        let mut ticks = tokio::time::interval(interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            if let Some(verdict) = self.check_website_references().await {
                self.egress.record(&verdict, Utc::now());
            }
        }
    }

    /// What is known of this probe's internet access, once it was asked.
    pub(crate) fn egress_report(&self) -> Option<EgressReport> {
        self.egress.report()
    }

    /// Asks the sites over `protocol` (`askReferences`), or shares a round already asking.
    /// Nothing else contacts them, so a check that is turned off reaches none of them.
    async fn ask_references(&self, protocol: OnlineCheckProtocol) -> Option<ReferenceSitesVerdict> {
        if !self.is_enabled {
            return None;
        }
        let sites = Arc::clone(&self.reference_sites);
        let ask = async move { ask_sites(&sites, protocol).await };
        self.share_round(protocol, ask).await
    }

    /// What `ask` finds of the sites, or the round that already asks them over `protocol`.
    async fn share_round(
        &self,
        protocol: OnlineCheckProtocol,
        ask: impl Future<Output = ReferenceSitesVerdict> + Send + 'static,
    ) -> Option<ReferenceSitesVerdict> {
        let verdict = {
            let mut book = self.book.lock();
            let now = book.now();
            let state = book.protocols.entry(protocol).or_default();
            if let Some(online_at) = state.last_online_at {
                if now.duration_since(online_at) < POSITIVE_TTL {
                    return Some(ReferenceSitesVerdict::ONLINE);
                }
                state.last_online_at = None;
            }
            match &state.in_progress {
                Some(round) if now.duration_since(round.started_at) < MAX_SHARING_AGE => {
                    round.verdict.clone()
                }
                _ => {
                    let id = self.next_round.fetch_add(1, Ordering::Relaxed);
                    let verdict = ask_round(ask, protocol, Arc::clone(&self.book), id)
                        .boxed()
                        .shared();
                    state.in_progress = Some(RoundInProgress {
                        started_at: now,
                        id,
                        verdict: verdict.clone(),
                    });
                    verdict
                }
            }
        };
        verdict.await
    }

    /// Moves this check's clock on by `by` (time travel in tests).
    #[cfg(test)]
    fn advance_clock(&self, by: Duration) {
        self.book.lock().skew += by;
    }
}

/// Runs `ask`, and records its answer if the round is still the protocol's current one: a newer
/// round may have replaced one that ran too long. `None` when an error in the probe's own code
/// ended it: the checks that share it go on, and the next one asks again.
async fn ask_round(
    ask: impl Future<Output = ReferenceSitesVerdict>,
    protocol: OnlineCheckProtocol,
    book: SharedBook,
    id: u64,
) -> Option<ReferenceSitesVerdict> {
    let verdict = faults::caught(ask).await.ok();
    let online = verdict.as_ref().is_some_and(|verdict| verdict.is_online);
    let mut book = book.lock();
    let now = book.now();
    let state = book.protocols.entry(protocol).or_default();
    if state
        .in_progress
        .as_ref()
        .is_some_and(|round| round.id == id)
    {
        state.in_progress = None;
        state.last_online_at = online.then_some(now);
    }
    verdict
}

/// Asks the sites in turn until one answers. A site that does not answer says why, if it can.
async fn ask_sites(sites: &ReferenceSites, protocol: OnlineCheckProtocol) -> ReferenceSitesVerdict {
    let asks: Vec<(String, BoxFuture<'_, Result<(), String>>)> = match protocol {
        OnlineCheckProtocol::Website => sites
            .websites
            .iter()
            .map(|site| {
                // The TS probe names a site by its domain.
                let name = site.strip_prefix("https://").unwrap_or(site).to_string();
                (name, ask_site(sites, site).boxed())
            })
            .collect(),
        OnlineCheckProtocol::Ping => sites
            .pings
            .iter()
            .map(|site| {
                let ask = ping_reference_site(
                    sites.ping_program.clone(),
                    site.clone(),
                    sites.ping_timeout,
                    sites.ping_retries,
                );
                (site.clone(), ask.map(answered).boxed())
            })
            .collect(),
        OnlineCheckProtocol::Port => sites
            .ports
            .iter()
            .map(|(host, port)| {
                let ask = async {
                    let connected =
                        check_port(host, *port, sites.port_timeout, sites.port_retries).await;
                    answered(connected.is_online)
                };
                (format!("{host}:{port}"), ask.boxed())
            })
            .collect(),
    };
    let mut verdict = ReferenceSitesVerdict {
        is_online: false,
        error: None,
    };
    for (site, ask) in asks {
        let Err(cause) = ask.await else {
            verdict = ReferenceSitesVerdict::ONLINE;
            break;
        };
        tracing::debug!(site = %site, "reference site did not answer");
        let cause = if cause.is_empty() {
            "no answer"
        } else {
            &cause
        };
        verdict.error = Some(format!("{site}: {cause}"));
    }
    verdict
}

/// A site that answered, or one that did without saying why not.
fn answered(is_online: bool) -> Result<(), String> {
    if is_online {
        Ok(())
    } else {
        Err(String::new())
    }
}

/// Whether the page `site` answered, and why not.
async fn ask_site(sites: &ReferenceSites, site: &str) -> Result<(), String> {
    let mut config = HttpMonitorRequestConfig::website(site, false, sites.ssrf_policy.clone());
    config.trusted_cas = sites.trusted_cas.clone();
    config.proxy = sites.proxy.clone();
    config.timeout = sites.timeout;
    config.retries = sites.retries;
    let outcome = execute_http_monitor(&config).await;
    let details = outcome.request_failed_details.as_ref();
    let error_code = details.and_then(|details| details.error_code.as_deref());
    // A page that is longer than the probe reads is an answer, too.
    if outcome.is_online || error_code == Some(RESPONSE_TOO_LARGE) {
        Ok(())
    } else {
        Err(outcome.failure_cause)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::check_budget;
    use crate::monitors::probe_egress::{run_scheduled, start_step, CheckTarget};
    use crate::monitors::website_api::MAX_HTTP_MONITOR_BODY_BYTES;
    use crate::test_support::{serve, FakeResolver};
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;

    /// A site that counts its visitors and answers each after `delay` with `status`.
    async fn site(
        status: StatusCode,
        delay: Duration,
    ) -> std::io::Result<(String, Arc<AtomicUsize>)> {
        let visits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&visits);
        let app = Router::new().route(
            "/",
            get(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(delay).await;
                    status
                }
            }),
        );
        Ok((format!("http://{}/", serve(app).await?), visits))
    }

    /// A site that hangs up on every connection, counting them.
    async fn unreachable_site() -> std::io::Result<(String, Arc<AtomicUsize>)> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let visits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&visits);
        tokio::spawn(async move {
            loop {
                let connection = listener.accept().await;
                counter.fetch_add(1, Ordering::SeqCst);
                drop(connection);
            }
        });
        Ok((url, visits))
    }

    #[tokio::test]
    async fn a_site_whose_page_is_longer_than_the_probe_reads_has_answered() -> std::io::Result<()>
    {
        let page = || async { "x".repeat(MAX_HTTP_MONITOR_BODY_BYTES + 1) };
        let address = serve(Router::new().route("/", get(page))).await?;
        let check = OnlineCheck::asking(vec![format!("http://{address}/")]);
        assert!(check.can_probe_website_monitors().await);
        Ok(())
    }

    #[test]
    fn the_cloud_asks_the_reference_sites_over_https() {
        let check = OnlineCheck::new(true, true, SsrfPolicy::default());
        let sites = &check.reference_sites;
        assert_eq!(
            sites.websites,
            vec![
                "https://google.com".to_string(),
                "https://facebook.com".to_string(),
                "https://microsoft.com".to_string(),
                "https://youtube.com".to_string(),
                "https://apple.com".to_string(),
            ]
        );
        assert!(format!("{check:?}").contains("google.com"));
        // A ping round pings the same sites, as a Ping monitor whose step sets nothing.
        assert_eq!(
            (sites.pings.clone(), sites.ping_timeout, sites.ping_retries),
            (
                REFERENCE_DOMAINS.map(ToString::to_string).to_vec(),
                Duration::from_secs(5),
                4
            )
        );
        // A port round connects to port 80 of each, as a Port monitor whose step sets nothing.
        assert_eq!(
            (sites.ports.clone(), sites.port_timeout, sites.port_retries),
            (
                REFERENCE_DOMAINS
                    .map(|domain| (domain.to_string(), 80))
                    .to_vec(),
                Duration::from_secs(5),
                4
            )
        );
    }

    #[tokio::test]
    async fn a_self_hosted_probe_reports_every_failed_check_it_does_not_hold() {
        let check = OnlineCheck::new(false, true, SsrfPolicy::default());
        // It learns whether it reaches the internet from the same sites, over HTTPS.
        assert_eq!(
            check.reference_sites.websites.len(),
            REFERENCE_DOMAINS.len()
        );
        assert_eq!(check.egress_report(), None);
        assert!(check.can_probe_website_monitors().await);
        assert!(check.can_probe_ping_monitors().await);
        assert!(check.can_probe_port_monitors().await);
    }

    /// A scheduled check of a public address, on a self-hosted probe that reached the
    /// internet: whether its failure is reported, and what the probe learned.
    async fn scheduled_public_check(
        check: &OnlineCheck,
        protocol: OnlineCheckProtocol,
    ) -> (bool, Option<EgressReport>) {
        check
            .egress()
            .record(&ReferenceSitesVerdict::ONLINE, Utc::now());
        let reported = run_scheduled(async {
            start_step(|| {
                CheckTarget::of("mon-1", "Port", &json!({ "monitorDestination": "1.1.1.1" }))
            });
            check.check(protocol).await
        })
        .await;
        (reported, check.egress_report())
    }

    #[tokio::test]
    async fn a_self_hosted_probe_that_lost_the_internet_holds_failures_of_public_addresses(
    ) -> std::io::Result<()> {
        let (down, visits) = unreachable_site().await?;
        let public = FakeResolver::answering(&[[1, 1, 1, 1].into()]);
        let check = OnlineCheck::self_hosted_asking(vec![down.clone()], public);
        for protocol in [
            OnlineCheckProtocol::Website,
            OnlineCheckProtocol::Ping,
            OnlineCheckProtocol::Port,
        ] {
            let (reported, report) = scheduled_public_check(&check, protocol).await;
            assert!(!reported, "{protocol:?}");
            let report = report.ok_or(std::io::Error::other("the probe learned nothing"))?;
            assert!(!report.reachable && report.has_reached && report.lost_at.is_some());
            assert_eq!(report.held_monitor_count, 1);
            let error = report.error.unwrap_or_default();
            assert!(error.starts_with(&format!("{down}: ")), "{error}");
            assert!(error.len() > down.len() + 2, "{error}");
        }
        // Every protocol asked the websites, each time.
        assert_eq!(visits.load(Ordering::SeqCst), 3);
        // A failure outside a scheduled check is reported without asking.
        assert!(check.can_probe_website_monitors().await);
        assert_eq!(visits.load(Ordering::SeqCst), 3);
        Ok(())
    }

    #[tokio::test]
    async fn the_sites_are_asked_outside_the_check_that_failed() -> std::io::Result<()> {
        // A site that answers after the check that failed has run out of time.
        let (slow, _) = site(StatusCode::OK, Duration::from_millis(1500)).await?;
        let public = FakeResolver::answering(&[[1, 1, 1, 1].into()]);
        let check = OnlineCheck::self_hosted_asking(vec![slow], public);
        let (reported, report) = check_budget::run(
            Some(Duration::from_secs(1)),
            scheduled_public_check(&check, OnlineCheckProtocol::Website),
        )
        .await;
        assert!(reported);
        assert_eq!(
            report.map(|report| (report.reachable, report.error)),
            Some((true, None))
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_internet_is_asked_for_as_the_probe_starts() -> std::io::Result<()> {
        let (up, visits) = site(StatusCode::OK, Duration::ZERO).await?;
        let check =
            OnlineCheck::self_hosted_asking(vec![up], FakeResolver::failing("no such host"));
        let watched = tokio::time::timeout(
            Duration::from_secs(1),
            check.watch_egress(Duration::from_secs(600)),
        )
        .await;
        // It watches until dropped, asking again after the interval.
        assert!(watched.is_err());
        assert_eq!(visits.load(Ordering::SeqCst), 1);
        let report = check.egress_report();
        assert_eq!(
            report.map(|report| (report.reachable, report.has_reached, report.holds_results)),
            Some((true, true, true))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_check_that_is_turned_off_asks_no_site_and_reports_every_failure(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Sites nobody reaches, over any protocol: a check that asked them would say the probe
        // is offline, and hold the failure.
        let (down, visits) = unreachable_site().await?;
        let port = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let dir = tempfile::tempdir()?;
        crate::test_support::write_script(
            dir.path(),
            "ping",
            "echo asked >> \"$0.asked\"; exit 1",
        )?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let public = || FakeResolver::answering(&[[1, 1, 1, 1].into()]);
        for (check, kind) in [
            (OnlineCheck::asking(vec![down.clone()]), "cloud"),
            (
                OnlineCheck::self_hosted_asking(vec![down.clone()], public()),
                "self-hosted",
            ),
        ] {
            let check = check
                .with_enabled(false)
                .pinging(vec!["192.0.2.1".into()], program.clone())
                .connecting(vec![("127.0.0.1".into(), port.local_addr()?.port())]);
            assert!(!check.is_enabled(), "{kind}");
            // As the probe starts, and on the timer: it ends without asking.
            let watch = check.watch_egress(Duration::from_millis(1));
            tokio::time::timeout(Duration::from_secs(5), watch).await?;
            assert_eq!(check.egress_report(), None, "{kind}");
            assert_eq!(check.check_website_references().await, None, "{kind}");
            // After a failed check, even one of a public address on a probe that had reached
            // the internet: exactly what is held while the check is on.
            for protocol in [
                OnlineCheckProtocol::Website,
                OnlineCheckProtocol::Ping,
                OnlineCheckProtocol::Port,
            ] {
                assert_eq!(check.ask_references(protocol).await, None);
                let (reported, _) = scheduled_public_check(&check, protocol).await;
                assert!(reported, "{kind} {protocol:?}");
            }
        }
        assert_eq!(visits.load(Ordering::SeqCst), 0);
        assert!(!dir.path().join("ping.asked").exists());
        let connected = tokio::time::timeout(Duration::from_millis(100), port.accept()).await;
        assert!(connected.is_err(), "a site's port was connected to");
        Ok(())
    }

    #[tokio::test]
    async fn connecting_to_the_sites_is_asked_and_kept_apart_from_fetching_them(
    ) -> std::io::Result<()> {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let open = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let (down, _) = unreachable_site().await?;
        let check = OnlineCheck::asking(vec![down]).connecting(vec![
            ("127.0.0.1".to_string(), closed.port()),
            ("127.0.0.1".to_string(), open.local_addr()?.port()),
        ]);
        assert!(check.can_probe_port_monitors().await);
        assert!(!check.can_probe_website_monitors().await);
        // Nothing answers the port round of a check that connects nowhere.
        let check = OnlineCheck::asking(Vec::new()).connecting(Vec::new());
        assert!(!check.can_probe_port_monitors().await);
        Ok(())
    }

    #[tokio::test]
    async fn pinging_the_sites_is_asked_and_kept_apart_from_fetching_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        // A ping that answers for 127.0.0.1 only.
        crate::test_support::write_script(
            dir.path(),
            "ping",
            "for last; do :; done\n\
             if [ \"$last\" = 127.0.0.1 ]; then\n\
             echo 'PING 127.0.0.1 (127.0.0.1) 56(84) bytes of data.'\n\
             echo '64 bytes from 127.0.0.1: icmp_seq=1 ttl=64 time=0.040 ms'\n\
             else echo \"$last\" >> \"$0.unanswered\"; exit 1; fi",
        )?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let (down, _) = unreachable_site().await?;
        let check = OnlineCheck::asking(vec![down]).pinging(
            vec!["192.0.2.1".into(), "127.0.0.1".into()],
            program.clone(),
        );
        assert!(check.can_probe_ping_monitors().await);
        assert!(!check.can_probe_website_monitors().await);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ping.unanswered"))?,
            "192.0.2.1\n"
        );
        // Nothing answers the ping round of a check that pings nothing.
        let check = OnlineCheck::asking(Vec::new()).pinging(Vec::new(), program);
        assert!(!check.can_probe_ping_monitors().await);
        Ok(())
    }

    #[tokio::test]
    async fn the_sites_are_asked_in_turn_and_a_positive_answer_is_kept_a_while(
    ) -> std::io::Result<()> {
        let (down, down_visits) = unreachable_site().await?;
        // Any answer counts, an error page too.
        let (up, up_visits) = site(StatusCode::INTERNAL_SERVER_ERROR, Duration::ZERO).await?;
        let (unasked, unasked_visits) = site(StatusCode::OK, Duration::ZERO).await?;
        let check = OnlineCheck::asking(vec![down, up, unasked]);
        assert!(check.can_probe_website_monitors().await);
        assert!(check.can_probe_website_monitors().await);
        assert_eq!(down_visits.load(Ordering::SeqCst), 1);
        assert_eq!(up_visits.load(Ordering::SeqCst), 1);
        assert_eq!(unasked_visits.load(Ordering::SeqCst), 0);
        // After 15 seconds the sites are asked again.
        check.advance_clock(POSITIVE_TTL);
        assert!(check.can_probe_website_monitors().await);
        assert_eq!(up_visits.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_negative_answer_is_never_kept() -> std::io::Result<()> {
        let (down, visits) = unreachable_site().await?;
        let check = OnlineCheck::asking(vec![down]);
        assert!(!check.can_probe_website_monitors().await);
        assert!(!check.can_probe_website_monitors().await);
        assert_eq!(visits.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn checks_failing_together_share_one_round() -> std::io::Result<()> {
        let (slow, visits) = site(StatusCode::OK, Duration::from_millis(200)).await?;
        let check = OnlineCheck::asking(vec![slow]);
        let (first, second) = tokio::join!(
            check.can_probe_website_monitors(),
            check.can_probe_website_monitors()
        );
        assert!(first && second);
        assert_eq!(visits.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_round_that_an_error_in_the_probe_s_code_ended_says_nothing() {
        // No sites to ask: none answers.
        let check = OnlineCheck::asking(Vec::new());
        let ended = check.share_round(OnlineCheckProtocol::Website, async {
            tokio::task::yield_now().await;
            std::panic::resume_unwind(Box::new("index out of bounds"))
        });
        // The failed check that shares the round is reported, and the next one asks again.
        let (ended, is_reported) = tokio::join!(ended, check.can_probe_website_monitors());
        assert_eq!((ended, is_reported), (None, true));
        assert!(!check.can_probe_website_monitors().await);
    }

    #[tokio::test]
    async fn a_round_running_too_long_is_not_shared_and_its_answer_is_dropped(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (slow, visits) = site(StatusCode::OK, Duration::from_millis(300)).await?;
        let check = OnlineCheck::asking(vec![slow]);
        let stale = tokio::spawn({
            let check = check.clone();
            async move { check.can_probe_website_monitors().await }
        });
        // Let the first round start, then make it five minutes old.
        tokio::time::sleep(Duration::from_millis(100)).await;
        check.advance_clock(MAX_SHARING_AGE);
        assert!(check.can_probe_website_monitors().await);
        assert!(tokio::time::timeout(Duration::from_secs(5), stale).await??);
        assert_eq!(visits.load(Ordering::SeqCst), 2);
        Ok(())
    }
}
