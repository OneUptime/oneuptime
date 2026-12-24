//! The live updates connections the App servers refused, and which way the
//! ones they took connected (#14998, the Node release's
//! `RealtimeConnectionErrors` and `RealtimeTransports`, #12776, #12976).
//!
//! A page's live updates connection (Socket.IO over Engine.IO, under
//! `/realtime/`) fails on the server when what reaches it is not what the
//! browser sent: a WebSocket request whose `Upgrade` header a proxy dropped,
//! or a request for a session no App server holds. The browser tries again,
//! or falls back to long-polling, and nobody hears about it. And a proxy that
//! does not pass WebSockets on leaves every page on long-polling, which is
//! slower, and nobody notices, because the pages still update.
//!
//! So each App server counts, in memory, every connection its realtime
//! server refuses, by why, and every one it takes, by the transport it
//! opened on and its upgrade to a WebSocket afterwards
//! ([`RealtimeConnectionCounts`]). The counts go to the server's cache at most every ten
//! seconds, under the Node release's keys, into the five-minute window (the
//! refusals) or the hour (the transports) they fell in, which every App
//! server adds to. OneUptime Health reads the last hour's refusals and the
//! last day's transports ([`read_realtime_connections`]) and says
//! ([`realtime_connection_findings`]):
//!
//! - `realtime-connection-errors`, worth a look: more than 100 refused in
//!   the last hour, with the reason behind most of them when one is;
//! - `live-updates-long-polling-only`, worth a look: a whole day of
//!   connections, none of which had a WebSocket.
//!
//! A count that could not be written is kept for the next write; a read
//! that cannot reach the cache is an error, never "none".

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError, CacheStructures};
use ou_config::setup::InstallKind;
use parking_lot::Mutex;

use crate::address_check::AddressCheckProxy;
use crate::address_check_findings::{proxy_fix, ProxyFixKind};
use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.RealtimeConnections`).
pub const REALTIME_CONNECTIONS_CHECK: &str = "realtime-connections";
/// Many live updates connections refused (`RealtimeConnectionErrors`).
pub const REALTIME_CONNECTION_ERRORS: &str = "realtime-connection-errors";
/// A day of connections without a WebSocket (`LiveUpdatesLongPollingOnly`).
pub const LIVE_UPDATES_LONG_POLLING_ONLY: &str = "live-updates-long-polling-only";
/// The findings of the check.
pub const REALTIME_CONNECTIONS_FINDINGS: [&str; 2] =
    [REALTIME_CONNECTION_ERRORS, LIVE_UPDATES_LONG_POLLING_ONLY];

/// The part of OneUptime live updates take, as a proxy in front of it is set
/// up for (`REALTIME_PATH`).
pub const REALTIME_PATH: &str = "/realtime/";
/// Over this many refused in the last hour, Health says so
/// (`REALTIME_CONNECTION_ERRORS_WARN_COUNT`).
pub const REALTIME_CONNECTION_ERRORS_WARN_COUNT: u64 = 100;
/// How far back the refusals are read, in minutes.
pub const REALTIME_CONNECTION_ERRORS_WINDOW_MINUTES: i64 = 60;
/// Each window of refusals, and how long the cache keeps one: twice the hour read.
const ERRORS_WINDOW_MS: i64 = 5 * 60 * 1000;
const ERRORS_KEY_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// How far back the transports are read, in hours (`REALTIME_TRANSPORTS_WINDOW_HOURS`).
pub const REALTIME_TRANSPORTS_WINDOW_HOURS: i64 = 24;
/// Fewer long-polling connections than this in a day say nothing: a page or
/// two, a browser extension or a network that blocks WebSockets
/// (`REALTIME_TRANSPORTS_MIN_CONNECTIONS`).
pub const REALTIME_TRANSPORTS_MIN_CONNECTIONS: u64 = 5;
/// Each hour's transports are kept a little longer than the day read.
const TRANSPORTS_WINDOW_MS: i64 = 60 * 60 * 1000;
const TRANSPORTS_KEY_TTL: Duration =
    Duration::from_secs((REALTIME_TRANSPORTS_WINDOW_HOURS as u64 + 2) * 60 * 60);
/// When counting began: kept while counts keep coming, a week after the last.
const SINCE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How often the counts go to the cache, while there are any.
pub const FLUSH_EVERY: Duration = Duration::from_secs(10);

/// Why a live updates connection was refused (`RealtimeConnectionErrorKind`),
/// as Engine.IO's `connection_error` says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RealtimeConnectionErrorKind {
    /// A WebSocket request without its `Upgrade` header: a proxy in front of
    /// OneUptime does not pass WebSocket connections on.
    UpgradeNotForwarded,
    /// A request for a session no App server holds: a WebSocket upgrade that
    /// reached an App server other than the one that opened it, or a
    /// session closed since.
    UnknownSession,
    /// A transport this server does not offer.
    UnknownTransport,
    /// Every other bad request: a transport mismatch.
    BadRequest,
    /// The rest: a handshake that is not a GET, an old client.
    Other,
}

impl RealtimeConnectionErrorKind {
    /// Every kind, as Node lists them.
    pub const ALL: [Self; 5] = [
        Self::UpgradeNotForwarded,
        Self::UnknownSession,
        Self::UnknownTransport,
        Self::BadRequest,
        Self::Other,
    ];

    /// As the cache counts it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UpgradeNotForwarded => "upgrade-not-forwarded",
            Self::UnknownSession => "unknown-session",
            Self::UnknownTransport => "unknown-transport",
            Self::BadRequest => "bad-request",
            Self::Other => "other",
        }
    }
}

/// The transport a live updates connection opened on, or its upgrade
/// afterwards (`RealtimeTransport`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RealtimeTransport {
    WebSocket,
    Polling,
    /// A long-polling connection that moved to a WebSocket afterwards.
    Upgraded,
}

impl RealtimeTransport {
    /// Every transport, as Node lists them.
    pub const ALL: [Self; 3] = [Self::WebSocket, Self::Polling, Self::Upgraded];

    /// As the cache counts it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WebSocket => "websocket",
            Self::Polling => "polling",
            Self::Upgraded => "upgraded",
        }
    }
}

/// Where the counts are kept: the Node release's keys, or a test's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealtimeConnectionsKeys {
    /// Each five-minute window of refusals is this, `-`, then its number.
    pub errors_prefix: String,
    /// Each hour of transports is this, `-`, then its number.
    pub transports_prefix: String,
    /// When counting the transports began.
    pub since: String,
}

impl Default for RealtimeConnectionsKeys {
    fn default() -> Self {
        Self {
            errors_prefix: "realtime-connection-errors".to_string(),
            transports_prefix: "realtime-transports".to_string(),
            since: "realtime-transports-since".to_string(),
        }
    }
}

impl RealtimeConnectionsKeys {
    /// The Node release's keys, each after `prefix`: a test's own.
    pub fn prefixed(prefix: &str) -> Self {
        let keys = Self::default();
        Self {
            errors_prefix: format!("{prefix}{}", keys.errors_prefix),
            transports_prefix: format!("{prefix}{}", keys.transports_prefix),
            since: format!("{prefix}{}", keys.since),
        }
    }

    /// The window of refusals a moment falls in (`getWindowKey`).
    pub fn errors_window(&self, at_ms: i64) -> String {
        format!(
            "{}-{}",
            self.errors_prefix,
            at_ms.div_euclid(ERRORS_WINDOW_MS)
        )
    }

    /// The hour of transports a moment falls in.
    pub fn transports_window(&self, at_ms: i64) -> String {
        format!(
            "{}-{}",
            self.transports_prefix,
            at_ms.div_euclid(TRANSPORTS_WINDOW_MS)
        )
    }
}

#[derive(Debug, Default)]
struct Pending {
    refused: BTreeMap<RealtimeConnectionErrorKind, i64>,
    connected: BTreeMap<RealtimeTransport, i64>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.refused.is_empty() && self.connected.is_empty()
    }

    fn add(&mut self, other: Pending) {
        for (kind, count) in other.refused {
            *self.refused.entry(kind).or_insert(0) += count;
        }
        for (transport, count) in other.connected {
            *self.connected.entry(transport).or_insert(0) += count;
        }
    }
}

/// What this App server's realtime server refused and took, counted in
/// memory, one add each, nothing logged, and added to the cache at most every
/// [`FLUSH_EVERY`] (Node's `RealtimeConnectionErrors` and `RealtimeTransports`).
pub struct RealtimeConnectionCounts {
    cache: Arc<dyn CacheBackend>,
    keys: RealtimeConnectionsKeys,
    pending: Mutex<Pending>,
    is_flush_due: AtomicBool,
    flush_every: Duration,
}

static RUNNING: OnceLock<Arc<RealtimeConnectionCounts>> = OnceLock::new();

/// The counts of this process's realtime server, once it counts: OneUptime
/// Health adds what it has not written yet before it reads.
pub fn running() -> Option<Arc<RealtimeConnectionCounts>> {
    RUNNING.get().cloned()
}

impl fmt::Debug for RealtimeConnectionCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealtimeConnectionCounts")
            .field("keys", &self.keys)
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl RealtimeConnectionCounts {
    /// The counts kept in `cache`.
    pub fn new(cache: impl CacheBackend + 'static) -> Self {
        Self {
            cache: Arc::new(cache),
            keys: RealtimeConnectionsKeys::default(),
            pending: Mutex::new(Pending::default()),
            is_flush_due: AtomicBool::new(false),
            flush_every: FLUSH_EVERY,
        }
    }

    /// Under keys of its own: a test's.
    pub fn with_keys(mut self, keys: RealtimeConnectionsKeys) -> Self {
        self.keys = keys;
        self
    }

    /// Written this long after the first count since the last write: a test's.
    pub fn with_flush_every(mut self, every: Duration) -> Self {
        self.flush_every = every;
        self
    }

    /// These counts, as this process's: the one its realtime server counts
    /// with. The first registered stays.
    pub fn register(self: &Arc<Self>) {
        let _ = RUNNING.set(Arc::clone(self));
    }

    /// One connection refused, for `kind`. Never fails.
    pub fn record_refusal(self: &Arc<Self>, kind: RealtimeConnectionErrorKind) {
        *self.pending.lock().refused.entry(kind).or_insert(0) += 1;
        self.schedule_flush();
    }

    /// One connection taken on `transport`, or its upgrade. Never fails.
    pub fn record_connection(self: &Arc<Self>, transport: RealtimeTransport) {
        *self.pending.lock().connected.entry(transport).or_insert(0) += 1;
        self.schedule_flush();
    }

    /// How many are counted here and not yet in the cache.
    pub fn pending_count(&self) -> i64 {
        let pending = self.pending.lock();
        pending.refused.values().sum::<i64>() + pending.connected.values().sum::<i64>()
    }

    fn schedule_flush(self: &Arc<Self>) {
        if self.is_flush_due.swap(true, Ordering::SeqCst) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            // Written at the next read, or the next count in a runtime.
            self.is_flush_due.store(false, Ordering::SeqCst);
            return;
        };
        let counts = Arc::clone(self);
        runtime.spawn(async move {
            tokio::time::sleep(counts.flush_every).await;
            counts.is_flush_due.store(false, Ordering::SeqCst);
            counts.flush().await;
        });
    }

    /// Adds this server's counts to their window and hour in the cache, and
    /// keeps when counting began. Never fails: counts that could not be
    /// written stay, for the next write.
    pub async fn flush(self: &Arc<Self>) {
        let counts = std::mem::take(&mut *self.pending.lock());
        if counts.is_empty() {
            return;
        }
        let now = Utc::now();
        let at = now.timestamp_millis();
        let written: Result<(), CacheError> = async {
            let window = self.keys.errors_window(at);
            for (kind, count) in &counts.refused {
                self.cache
                    .hash_increment_with_expiry(&window, kind.as_str(), *count, ERRORS_KEY_TTL)
                    .await?;
            }
            if !counts.connected.is_empty() {
                let hour = self.keys.transports_window(at);
                for (transport, count) in &counts.connected {
                    self.cache
                        .hash_increment_with_expiry(
                            &hour,
                            transport.as_str(),
                            *count,
                            TRANSPORTS_KEY_TTL,
                        )
                        .await?;
                }
                self.cache
                    .keep_first_with_expiry(
                        &self.keys.since,
                        &now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                        SINCE_TTL,
                    )
                    .await?;
            }
            Ok(())
        }
        .await;
        if let Err(err) = written {
            self.pending.lock().add(counts);
            tracing::debug!(error = %err, "Could not count the live updates connections.");
            self.schedule_flush();
        }
    }
}

/// The connections every App server refused in the last hour, by why
/// (`RealtimeConnectionErrorCounts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RealtimeConnectionErrorCounts {
    pub total: u64,
    pub by_kind: BTreeMap<RealtimeConnectionErrorKind, u64>,
}

impl RealtimeConnectionErrorCounts {
    /// Several windows' counts, added up (`add`): what is not a count is left out.
    pub fn add<'a>(
        windows: impl IntoIterator<Item = &'a std::collections::HashMap<String, String>>,
    ) -> Self {
        let mut counts = Self::default();
        for window in windows {
            for kind in RealtimeConnectionErrorKind::ALL {
                let count = window
                    .get(kind.as_str())
                    .map_or(0, |value| read_count(value));
                if count > 0 {
                    *counts.by_kind.entry(kind).or_insert(0) += count;
                    counts.total += count;
                }
            }
        }
        counts
    }

    /// The kind behind most of them, when there are any (`getMostCommonKind`).
    pub fn most_common_kind(&self) -> Option<RealtimeConnectionErrorKind> {
        let mut most: Option<(RealtimeConnectionErrorKind, u64)> = None;
        for kind in RealtimeConnectionErrorKind::ALL {
            let count = self.by_kind.get(&kind).copied().unwrap_or(0);
            if count > most.map_or(0, |(_, most)| most) {
                most = Some((kind, count));
            }
        }
        most.map(|(kind, _)| kind)
    }

    /// Many enough that Health says so (`isTooMany`).
    pub fn is_too_many(&self) -> bool {
        self.total > REALTIME_CONNECTION_ERRORS_WARN_COUNT
    }
}

/// The connections every App server took in the last day, by transport
/// (`RealtimeTransportCounts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RealtimeTransportCounts {
    pub websocket: u64,
    pub polling: u64,
    pub upgraded: u64,
    /// Since when the App servers have counted; none when nothing was counted.
    pub counting_since: Option<DateTime<Utc>>,
    /// How many whole hours they have counted for, when it was read.
    pub counted_hours: i64,
}

impl RealtimeTransportCounts {
    /// Hourly counts, as the cache holds them, added up (`add`).
    pub fn add<'a>(
        windows: impl IntoIterator<Item = &'a std::collections::HashMap<String, String>>,
        counting_since: Option<&str>,
        now: DateTime<Utc>,
    ) -> Self {
        let since = counting_since
            .and_then(|since| DateTime::parse_from_rfc3339(since).ok())
            .map(|since| since.with_timezone(&Utc));
        let mut counts = Self {
            counting_since: since,
            counted_hours: since.map_or(0, |since| (now - since).num_hours().max(0)),
            ..Self::default()
        };
        for window in windows {
            for transport in RealtimeTransport::ALL {
                let count = window
                    .get(transport.as_str())
                    .map_or(0, |value| read_count(value));
                match transport {
                    RealtimeTransport::WebSocket => counts.websocket += count,
                    RealtimeTransport::Polling => counts.polling += count,
                    RealtimeTransport::Upgraded => counts.upgraded += count,
                }
            }
        }
        counts
    }

    /// Whether a whole day of connections never had a WebSocket
    /// (`isLongPollingOnly`): the App servers counted for a day, enough
    /// opened on long-polling, and none opened on a WebSocket or upgraded to one.
    pub fn is_long_polling_only(&self) -> bool {
        self.counted_hours >= REALTIME_TRANSPORTS_WINDOW_HOURS
            && self.polling >= REALTIME_TRANSPORTS_MIN_CONNECTIONS
            && self.websocket == 0
            && self.upgraded == 0
    }
}

/// A count as the cache holds it: a whole number from 0 (`readCount`).
fn read_count(value: &str) -> u64 {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|count| count.is_finite() && *count > 0.0)
        .map_or(0, |count| count.floor() as u64)
}

/// What OneUptime Health reads of the live updates connections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RealtimeConnections {
    pub errors: RealtimeConnectionErrorCounts,
    pub transports: RealtimeTransportCounts,
}

/// The connections every App server refused in the last hour and took in
/// the last day (`read`), after this process's counts are written.
pub async fn read_realtime_connections(
    cache: &dyn CacheBackend,
    keys: &RealtimeConnectionsKeys,
    now: DateTime<Utc>,
) -> Result<RealtimeConnections, CacheError> {
    if let Some(counts) = running() {
        counts.flush().await;
    }
    let at = now.timestamp_millis();
    let windows = (REALTIME_CONNECTION_ERRORS_WINDOW_MINUTES * 60 * 1000 + ERRORS_WINDOW_MS - 1)
        / ERRORS_WINDOW_MS;
    let mut refused = Vec::new();
    for window in 0..windows {
        refused.push(
            cache
                .hash_entries(&keys.errors_window(at - window * ERRORS_WINDOW_MS))
                .await?,
        );
    }
    let since = cache.get(&keys.since).await?;
    let mut hours = Vec::new();
    for hour in 0..REALTIME_TRANSPORTS_WINDOW_HOURS {
        hours.push(
            cache
                .hash_entries(&keys.transports_window(at - hour * TRANSPORTS_WINDOW_MS))
                .await?,
        );
    }
    Ok(RealtimeConnections {
        errors: RealtimeConnectionErrorCounts::add(&refused),
        transports: RealtimeTransportCounts::add(&hours, since.as_deref(), now),
    })
}

/// What OneUptime Health says of the live updates connections
/// (`realtimeConnectionFindings`, `liveUpdatesLongPollingFindings`). Past
/// [`REALTIME_CONNECTION_ERRORS_WARN_COUNT`] refused in the last hour, worth
/// a look, with the reason behind most of them when one is; a day of
/// connections none of which had a WebSocket, worth a look, with the fix
/// for any proxy.
pub fn realtime_connection_findings(
    connections: &RealtimeConnections,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    realtime_connection_findings_behind(connections, install_kind, None)
}

/// [`realtime_connection_findings`], the long-polling finding's fix the one of
/// `proxy`, the proxy the last address check named, when it named one
/// (`getProxyFix(ProxyFixKind.WebSocket, facts.addressCheck?.proxy)`, #15383).
pub fn realtime_connection_findings_behind(
    connections: &RealtimeConnections,
    install_kind: InstallKind,
    proxy: Option<AddressCheckProxy>,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let mut findings = Vec::new();
    let errors = &connections.errors;
    if errors.is_too_many() {
        let kind = errors.most_common_kind();
        let is_most = kind
            .is_some_and(|kind| errors.by_kind.get(&kind).copied().unwrap_or(0) * 2 > errors.total);
        let mut built = finding(
            REALTIME_CONNECTION_ERRORS,
            InstallationHealthLevel::Warn,
            install_kind,
        );
        let said = match kind {
            Some(RealtimeConnectionErrorKind::UpgradeNotForwarded) if is_most => {
                Some("upgradeNotForwarded")
            }
            Some(RealtimeConnectionErrorKind::UnknownSession) if is_most => Some("unknownSession"),
            _ => None,
        };
        if let Some(said) = said {
            built = built
                .words(catalogue.word(&format!("realtimeConnectionErrors.{said}")))
                .fix(catalogue.word(&format!("realtimeConnectionErrors.{said}Fix")));
        }
        findings.push(
            built
                .value("path", REALTIME_PATH)
                .plural(
                    "connections",
                    catalogue.plural("liveUpdatesConnections", errors.total),
                )
                .build(),
        );
    }
    let transports = &connections.transports;
    if transports.is_long_polling_only() {
        let mut built = finding(
            LIVE_UPDATES_LONG_POLLING_ONLY,
            InstallationHealthLevel::Warn,
            install_kind,
        );
        if proxy.is_some() {
            // Node asked for it without the install kind: never the quickstart's own words.
            built = built.fix(&proxy_fix(
                ProxyFixKind::WebSocket,
                proxy,
                InstallKind::Unknown,
            ));
        }
        findings.push(
            built
                .value("path", REALTIME_PATH)
                .plural(
                    "connections",
                    catalogue.plural("liveUpdatesConnections", transports.polling),
                )
                .build(),
        );
    }
    findings
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn window(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(field, value)| ((*field).to_string(), (*value).to_string()))
            .collect()
    }

    fn refused(pairs: &[(RealtimeConnectionErrorKind, u64)]) -> RealtimeConnections {
        let total = pairs.iter().map(|(_, count)| count).sum();
        RealtimeConnections {
            errors: RealtimeConnectionErrorCounts {
                total,
                by_kind: pairs.iter().copied().collect(),
            },
            transports: RealtimeTransportCounts::default(),
        }
    }

    #[test]
    fn the_counts_are_kept_under_the_node_releases_keys() {
        let keys = RealtimeConnectionsKeys::default();
        // 2026-12-18T20:00:00Z, in its five-minute window and its hour.
        let at = 1_766_088_000_000;
        assert_eq!(
            keys.errors_window(at),
            format!("realtime-connection-errors-{}", at / 300_000)
        );
        assert_eq!(
            keys.transports_window(at),
            format!("realtime-transports-{}", at / 3_600_000)
        );
        assert_eq!(keys.since, "realtime-transports-since");
        assert_eq!(
            RealtimeConnectionsKeys::prefixed("t:").since,
            "t:realtime-transports-since"
        );
    }

    #[test]
    fn every_app_servers_windows_add_up_and_what_is_not_a_count_is_left_out() {
        let added = RealtimeConnectionErrorCounts::add(&[
            window(&[("upgrade-not-forwarded", "60"), ("other", "x")]),
            window(&[("upgrade-not-forwarded", "50"), ("unknown-session", "-3")]),
        ]);
        assert_eq!(added.total, 110);
        assert_eq!(
            added.most_common_kind(),
            Some(RealtimeConnectionErrorKind::UpgradeNotForwarded)
        );
        assert!(added.is_too_many());
        assert!(!RealtimeConnectionErrorCounts::add(&[window(&[("other", "100")])]).is_too_many());

        let now = Utc::now();
        let since = (now - chrono::Duration::hours(25)).to_rfc3339();
        let transports = RealtimeTransportCounts::add(
            &[window(&[("polling", "4")]), window(&[("polling", "3")])],
            Some(&since),
            now,
        );
        assert_eq!(transports.polling, 7);
        assert_eq!(transports.counted_hours, 25);
        assert!(transports.is_long_polling_only());
        // One WebSocket, or one upgrade, clears it; so does less than a day counted.
        let with_one = RealtimeTransportCounts::add(
            &[window(&[("polling", "7"), ("upgraded", "1")])],
            Some(&since),
            now,
        );
        assert!(!with_one.is_long_polling_only());
        let young = RealtimeTransportCounts::add(
            &[window(&[("polling", "7")])],
            Some(&(now - chrono::Duration::hours(3)).to_rfc3339()),
            now,
        );
        assert!(!young.is_long_polling_only());
        assert!(
            !RealtimeTransportCounts::add(&[window(&[("polling", "7")])], None, now)
                .is_long_polling_only()
        );
    }

    #[test]
    fn many_refused_are_said_with_the_reason_behind_most_of_them() {
        use RealtimeConnectionErrorKind::{BadRequest, UnknownSession, UpgradeNotForwarded};

        let found = realtime_connection_findings(
            &refused(&[(UpgradeNotForwarded, 120)]),
            InstallKind::Kubernetes,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "realtime-connection-errors");
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert_eq!(
            found[0].sentence,
            "120 live updates connections to /realtime/ failed in the last hour, most of them WebSocket requests that reached OneUptime without their Upgrade header: a proxy in front of OneUptime does not forward WebSocket connections, so browsers fall back to long-polling."
        );
        assert_eq!(
            found[0].fix_sentence.as_deref(),
            Some("Have the proxy forward the Upgrade and Connection headers for /realtime/, as the proxy guide shows.")
        );
        assert_eq!(
            found[0].guide_path.as_deref(),
            Some("/docs/installation/kubernetes#live-updates-do-not-reach-the-browser")
        );

        let found = realtime_connection_findings(
            &refused(&[(UnknownSession, 80), (BadRequest, 30)]),
            InstallKind::DockerCompose,
        );
        assert!(found[0]
            .sentence
            .contains("most of them long-polling requests"));
        assert_eq!(
            found[0].guide_path.as_deref(),
            Some("/docs/installation/docker-compose#configure-the-proxy")
        );

        // No reason behind most of them: the catalogue's words.
        let found = realtime_connection_findings(
            &refused(&[(UnknownSession, 60), (UpgradeNotForwarded, 60)]),
            InstallKind::Unknown,
        );
        assert_eq!(
            found[0].sentence,
            "120 live updates connections to /realtime/ failed in the last hour, so some pages do not update on their own."
        );
        // A hundred or fewer: nothing said.
        assert!(realtime_connection_findings(
            &refused(&[(UpgradeNotForwarded, 100)]),
            InstallKind::Unknown
        )
        .is_empty());
    }

    #[test]
    fn a_day_of_long_polling_only_says_a_proxy_blocks_websockets() {
        let connections = RealtimeConnections {
            errors: RealtimeConnectionErrorCounts::default(),
            transports: RealtimeTransportCounts {
                polling: 12,
                counted_hours: 30,
                ..RealtimeTransportCounts::default()
            },
        };
        let found = realtime_connection_findings(&connections, InstallKind::DockerCompose);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "live-updates-long-polling-only");
        assert_eq!(
            found[0].sentence,
            "A proxy in front of OneUptime blocks WebSockets: none of the 12 live updates connections opened in the last day had a WebSocket, so pages use long-polling, which is slower and needs each page's requests to reach the same App server."
        );
        assert!(found[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.starts_with(
                "Have the proxy pass on the Upgrade and Connection headers for /realtime/"
            )));
    }

    /// Behind the proxy the last address check named, the fix is that proxy's
    /// (`getProxyFix(ProxyFixKind.WebSocket, facts.addressCheck?.proxy)`, #15383):
    /// on the quickstart too, as Node asked it without the install kind.
    #[test]
    fn a_day_of_long_polling_behind_a_named_proxy_says_that_proxy_s_fix() {
        let connections = RealtimeConnections {
            errors: RealtimeConnectionErrorCounts::default(),
            transports: RealtimeTransportCounts {
                polling: 12,
                counted_hours: 30,
                ..RealtimeTransportCounts::default()
            },
        };
        for install_kind in [
            InstallKind::DockerCompose,
            InstallKind::DockerComposeQuickstart,
        ] {
            let found = realtime_connection_findings_behind(
                &connections,
                install_kind,
                Some(AddressCheckProxy::Nginx),
            );
            assert_eq!(found.len(), 1);
            assert_eq!(
                found[0].fix_sentence.as_deref(),
                Some("In Nginx, add proxy_set_header Upgrade $http_upgrade; and proxy_set_header Connection \"upgrade\"; with proxy_http_version 1.1; where it passes requests on to OneUptime, then reload Nginx."),
                "{install_kind:?}"
            );
        }
        // No proxy named: the fix for any proxy, as before.
        let any =
            realtime_connection_findings_behind(&connections, InstallKind::DockerCompose, None);
        assert_eq!(
            any[0].fix_sentence,
            realtime_connection_findings(&connections, InstallKind::DockerCompose)[0].fix_sentence
        );
    }
}
