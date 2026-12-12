//! Whether this probe can reach the internet at all, asked before a failed check is
//! reported (`packages/Probe/Utils/OnlineCheck.ts`): when it cannot, the check says nothing
//! about the monitor, and the TS probe reported no result for it.
//!
//! On OneUptime's cloud (`BILLING_ENABLED`) the probe asks well-known sites in turn until one
//! answers. A positive answer is kept for 15 seconds, a negative one never, and checks that
//! fail at the same time share one round of asking. A self-hosted probe reports every failed
//! check here: the TS probe's `ProbeEgress`, which holds some of them after the probe lost
//! the internet access it had, is not ported yet.

use crate::monitors::ping::{
    ping_reference_site, PingProgram, DEFAULT_PING_RETRIES, DEFAULT_PING_TIMEOUT,
};
use crate::monitors::website_api::{execute_http_monitor, HttpMonitorRequestConfig};
use futures::future::{BoxFuture, FutureExt, Shared};
use ou_http_kit::SsrfPolicy;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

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
/// seconds an attempt, four retries a second apart.
const REFERENCE_TIMEOUT: Duration = Duration::from_secs(5);
const REFERENCE_RETRIES: u32 = 4;
const REFERENCE_RETRY_PAUSE: Duration = Duration::from_secs(1);

/// What a failed check of a monitor type asks the reference sites with. Each is asked and
/// remembered on its own: reaching the sites one way does not prove the others work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum OnlineCheckProtocol {
    /// An HTTPS request (`canProbeMonitorWebsiteMonitors`).
    Website,
    /// A ping (`canProbeMonitorPingMonitors`).
    Ping,
}

/// The sites asked and how.
#[derive(Debug, Clone)]
struct ReferenceSites {
    /// The pages a website round fetches.
    websites: Vec<String>,
    /// The policy the website requests follow.
    ssrf_policy: SsrfPolicy,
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
}

impl ReferenceSites {
    /// What a round of `protocol` asks, in order.
    fn asked(&self, protocol: OnlineCheckProtocol) -> &[String] {
        match protocol {
            OnlineCheckProtocol::Website => &self.websites,
            OnlineCheckProtocol::Ping => &self.pings,
        }
    }
}

/// A round of asking still running, shared by the checks that wait for it.
struct RoundInProgress {
    started_at: Instant,
    id: u64,
    verdict: Shared<BoxFuture<'static, bool>>,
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
    /// `None` on a self-hosted probe, which reports every failed check.
    reference_sites: Option<Arc<ReferenceSites>>,
    book: SharedBook,
    next_round: Arc<AtomicU64>,
}

impl std::fmt::Debug for OnlineCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnlineCheck")
            .field("reference_sites", &self.reference_sites)
            .finish_non_exhaustive()
    }
}

impl OnlineCheck {
    /// The check a probe runs: the reference sites on OneUptime's cloud (`billing_enabled`),
    /// none on a self-hosted probe.
    pub(crate) fn new(billing_enabled: bool, ssrf_policy: SsrfPolicy) -> Self {
        let sites = ReferenceSites {
            websites: REFERENCE_DOMAINS
                .iter()
                .map(|domain| format!("https://{domain}"))
                .collect(),
            ssrf_policy,
            timeout: REFERENCE_TIMEOUT,
            retries: REFERENCE_RETRIES,
            pings: REFERENCE_DOMAINS.iter().map(ToString::to_string).collect(),
            ping_program: PingProgram::default(),
            ping_timeout: DEFAULT_PING_TIMEOUT,
            ping_retries: DEFAULT_PING_RETRIES,
        };
        Self::with_sites(billing_enabled.then_some(sites))
    }

    fn with_sites(reference_sites: Option<ReferenceSites>) -> Self {
        Self {
            reference_sites: reference_sites.map(Arc::new),
            book: SharedBook::default(),
            next_round: Arc::new(AtomicU64::new(0)),
        }
    }

    /// A cloud probe's check asking `websites` (local fakes in tests), one attempt each.
    #[cfg(test)]
    pub(crate) fn asking(websites: Vec<String>) -> Self {
        Self::with_sites(Some(ReferenceSites {
            websites,
            ssrf_policy: crate::test_support::loopback_ssrf_policy(),
            timeout: Duration::from_secs(2),
            retries: 0,
            pings: Vec::new(),
            ping_program: PingProgram::default(),
            ping_timeout: Duration::from_secs(1),
            ping_retries: 0,
        }))
    }

    /// This check, its ping rounds pinging `hosts` with `program` (fakes in tests).
    #[cfg(test)]
    pub(crate) fn pinging(self, hosts: Vec<String>, program: PingProgram) -> Self {
        let sites = self.reference_sites.as_deref().map(|sites| ReferenceSites {
            pings: hosts,
            ping_program: program,
            ..sites.clone()
        });
        Self::with_sites(sites)
    }

    /// Whether a failed Website-like check (SQL, Database, DNS) is to be reported.
    pub(crate) async fn can_probe_website_monitors(&self) -> bool {
        self.check(OnlineCheckProtocol::Website).await
    }

    /// Whether a failed Ping or IP check is to be reported.
    pub(crate) async fn can_probe_ping_monitors(&self) -> bool {
        self.check(OnlineCheckProtocol::Ping).await
    }

    async fn check(&self, protocol: OnlineCheckProtocol) -> bool {
        let Some(sites) = &self.reference_sites else {
            return true;
        };
        let verdict = {
            let mut book = self.book.lock();
            let now = book.now();
            let state = book.protocols.entry(protocol).or_default();
            if let Some(online_at) = state.last_online_at {
                if now.duration_since(online_at) < POSITIVE_TTL {
                    return true;
                }
                state.last_online_at = None;
            }
            match &state.in_progress {
                Some(round) if now.duration_since(round.started_at) < MAX_SHARING_AGE => {
                    round.verdict.clone()
                }
                _ => {
                    let id = self.next_round.fetch_add(1, Ordering::Relaxed);
                    let verdict =
                        ask_round(Arc::clone(sites), protocol, Arc::clone(&self.book), id)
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

/// Asks the sites in turn until one answers, and records the answer if the round is still
/// the protocol's current one: a newer round may have replaced one that ran too long.
async fn ask_round(
    sites: Arc<ReferenceSites>,
    protocol: OnlineCheckProtocol,
    book: SharedBook,
    id: u64,
) -> bool {
    let mut online = false;
    for site in sites.asked(protocol) {
        let answered = match protocol {
            OnlineCheckProtocol::Website => ask_site(&sites, site).await,
            OnlineCheckProtocol::Ping => {
                ping_reference_site(
                    sites.ping_program.clone(),
                    site.clone(),
                    sites.ping_timeout,
                    sites.ping_retries,
                )
                .await
            }
        };
        if answered {
            online = true;
            break;
        }
        tracing::debug!(site = %site, "reference site did not answer");
    }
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
    online
}

/// Whether the page `site` answered.
async fn ask_site(sites: &ReferenceSites, site: &str) -> bool {
    let mut config = HttpMonitorRequestConfig::website(site, false, sites.ssrf_policy.clone());
    config.timeout = sites.timeout;
    config.retries = sites.retries;
    config.retry_delay = REFERENCE_RETRY_PAUSE;
    execute_http_monitor(&config).await.is_online
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::serve;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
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

    #[test]
    fn the_cloud_asks_the_reference_sites_over_https() {
        let check = OnlineCheck::new(true, SsrfPolicy::default());
        let sites = check
            .reference_sites
            .as_deref()
            .map(|sites| sites.websites.clone());
        assert_eq!(
            sites,
            Some(vec![
                "https://google.com".to_string(),
                "https://facebook.com".to_string(),
                "https://microsoft.com".to_string(),
                "https://youtube.com".to_string(),
                "https://apple.com".to_string(),
            ])
        );
        assert!(format!("{check:?}").contains("google.com"));
        // A ping round pings the same sites, as a Ping monitor whose step sets nothing.
        let pinged = check
            .reference_sites
            .as_deref()
            .map(|sites| (sites.pings.clone(), sites.ping_timeout, sites.ping_retries));
        assert_eq!(
            pinged,
            Some((
                REFERENCE_DOMAINS.map(ToString::to_string).to_vec(),
                Duration::from_secs(5),
                4
            ))
        );
    }

    #[tokio::test]
    async fn a_self_hosted_probe_reports_every_failed_check() {
        let check = OnlineCheck::new(false, SsrfPolicy::default());
        assert!(check.can_probe_website_monitors().await);
        assert!(check.can_probe_ping_monitors().await);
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
