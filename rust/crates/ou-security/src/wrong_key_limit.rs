//! Different wrong keys, counted for the client that sends them (Node's
//! `Utils/RateLimit/WrongKeyLimit.ts` and `WrongComponentKeyLimit.ts`).
//!
//! A key OneUptime's own services and components prove who they are with - the cluster
//! key, a probe's, a Runner's or an AI agent's own key, the key that registers a global
//! probe - may be set by hand, so every route that takes one limits how many wrong ones
//! one caller may try. Each limit is a [`WrongKeyLimit`] with its own sets in the shared
//! counter ([`WrongKeyLimitSpec`]), and they all keep one rule:
//!
//! - One client may present `per_address` (10) different wrong keys in a window (15
//!   minutes). The next different wrong key is refused (429), and so is every request the
//!   client makes with such a key until the window ends, whichever key it carries, the
//!   right one too: answering a right key as right would leave the limit no limit on
//!   guessing. A request with the right key is never counted.
//! - Different keys, not requests: a probe or a Runner that still holds an old key sends
//!   that one key on every call, which is one key however many calls, and it is let
//!   through the moment it has the right one. Somebody guessing has to try a new key
//!   every time.
//! - Counted per address, and for an IPv6 client per `/64` as well, with room for ten
//!   addresses. A key one component owns (a probe's, a Runner's, an AI agent's) is counted
//!   for that component alone (its `subject`).
//! - Never on a private network address: the bundled probes, the global Runner and the
//!   app's own services call from one, and such an address is often many callers', so a
//!   key presented from one is compared as it always was, never counted or refused.
//! - Fails open: a counter that cannot be reached, or does not answer within
//!   [`WRONG_KEY_COUNT_TIMEOUT`], leaves the key to be compared as it always was.
//!
//! What the counter keeps of a wrong key is the caller's digest of it (an HMAC under a key
//! of the installation's own), never the key: a wrong key can be a near miss, or the real
//! key of another component or installation.

use crate::auth_middleware::hmac_sha256_bytes;
use crate::client_ip::{get_ipv6_network_rate_limit, is_private_network_address, RateLimitClient};
#[cfg(any(test, feature = "testkit"))]
use crate::rate_limit::build_rate_limit_response;
use crate::rate_limit::{
    seconds_until_window_end, window_index_for, DistinctRefusal, InMemoryRateLimitStore,
    RateLimitStore, RATE_LIMIT_TTL_MULTIPLIER,
};
#[cfg(any(test, feature = "testkit"))]
use axum::body::Body;
#[cfg(any(test, feature = "testkit"))]
use axum::http::{Response, StatusCode};
use ou_config::setup::is_shipped_secret_value;
use ou_crypto::derive_purpose_key;
use ou_runtime::app_metrics::access::{
    count_rate_limit_refusal, count_rate_limit_unavailable, RateLimitGranularity,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The longest a count may take before the key is compared without it
/// (`WRONG_KEY_COUNT_TIMEOUT_MS`): a stalled counter must not hold every request behind it,
/// a probe's heartbeat included.
pub const WRONG_KEY_COUNT_TIMEOUT: Duration = Duration::from_millis(2_000);

/// How often a failing count is logged (`COUNTER_FAILED_LOG_INTERVAL_MS`): whatever broke the
/// counter broke it for every request, and a line per request would bury the incident.
const COUNT_FAILED_LOG_INTERVAL_MS: u64 = 60 * 1000;

/// One wrong-key limit's own words and sets (`WrongKeyLimitSpec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrongKeyLimitSpec {
    /// What a log line calls this limit: `"wrong cluster key"`.
    pub scope: &'static str,
    /// Who logs a client that went over it: `"ClusterKeyAuthorization"`.
    pub log_source: &'static str,
    /// What such a client sent too many of: `"different wrong cluster keys"`.
    pub counted_keys: &'static str,
    /// Where the limit keeps its sets in the shared counter: `"cluster-key:wrong-keys:"`.
    pub key_prefix: &'static str,
    /// How many different wrong keys one address may present in a window.
    pub per_address: u64,
    /// The window, in seconds.
    pub window_seconds: u64,
    /// What is logged, once a minute at most, when the count fails.
    pub count_failed_message: &'static str,
}

/// A client refused for the different wrong keys it sent (`WrongKeyRefusal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrongKeyRefusal {
    /// Seconds until the window ends, when the client may present keys again (`>= 1`).
    pub retry_after_seconds: u64,
    /// The client's IPv6 `/64` when the addresses of that network together went over the
    /// limit; `None` when the client itself did.
    pub ipv6_network_64: Option<String>,
    /// `true` only for the request that first went over the limit in its window.
    pub is_first_refusal_in_window: bool,
}

/// What one count of a client's wrong keys came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WrongKeyCount {
    /// Nothing was counted, and nothing refused: a private network address, or a counter
    /// that could not be reached or did not answer in time (fails open).
    NotCounted,
    /// Counted, and within the limit.
    Allowed,
    /// The client is over the limit.
    Refused(WrongKeyRefusal),
}

impl WrongKeyCount {
    /// The refusal to answer with, if the client is over the limit.
    pub fn refusal(self) -> Option<WrongKeyRefusal> {
        match self {
            Self::Refused(refusal) => Some(refusal),
            Self::NotCounted | Self::Allowed => None,
        }
    }
}

/// One wrong-key limit: [`WrongKeyLimitSpec`]'s sets in a [`RateLimitStore`], kept by the
/// rule every such limit keeps (module docs).
#[derive(Clone)]
pub struct WrongKeyLimit {
    /// Its words and sets.
    pub spec: WrongKeyLimitSpec,
    /// How long a count may take before the key is compared without it.
    pub count_timeout: Duration,
    store: Arc<dyn RateLimitStore>,
    count_failed_logged_at_ms: Arc<AtomicU64>,
}

impl std::fmt::Debug for WrongKeyLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WrongKeyLimit")
            .field("spec", &self.spec)
            .field("count_timeout", &self.count_timeout)
            .field("store", &self.store)
            .finish()
    }
}

impl WrongKeyLimit {
    /// A limit keeping `spec`'s sets in `store`.
    pub fn new(spec: WrongKeyLimitSpec, store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            spec,
            count_timeout: WRONG_KEY_COUNT_TIMEOUT,
            store,
            count_failed_logged_at_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    /// For a request that presented a key, once the key was compared: the refusal to
    /// answer it with when its client is over the limit - the wrong key it presented
    /// counted first - or `None`, when it may be answered as its key deserves
    /// (`WrongKeyLimit.check`).
    ///
    /// `wrong_key` is what to keep of a wrong key (the caller's digest of it), or `None`
    /// to keep nothing: for the right key, which is never counted, and for a request asked
    /// about before its key is compared. `subject` is the one component the key is that
    /// component's own key for, when it is one, in one spelling.
    pub async fn check(
        &self,
        client_ip: &str,
        wrong_key: Option<&str>,
        subject: Option<&str>,
    ) -> Option<WrongKeyRefusal> {
        self.count(client_ip, wrong_key, subject).await.refusal()
    }

    /// [`Self::check`], saying whether anything was counted at all.
    pub async fn count(
        &self,
        client_ip: &str,
        wrong_key: Option<&str>,
        subject: Option<&str>,
    ) -> WrongKeyCount {
        count_different_wrong_keys(
            self.store.as_ref(),
            &self.spec,
            self.count_timeout,
            &self.count_failed_logged_at_ms,
            client_ip,
            wrong_key,
            subject,
        )
        .await
    }

    /// The clock the windows are counted on (the store's).
    fn now_ms(&self) -> u64 {
        self.store.now_ms()
    }
}

/// The count every wrong-key limit makes (`WrongKeyLimit.check`), for `spec`'s sets in
/// `store`: a private network address is never counted; the check and the count of a wrong
/// key are one step in the store; a store that fails or takes longer than `count_timeout`
/// fails open, logged once a minute at most.
pub(crate) async fn count_different_wrong_keys(
    store: &dyn RateLimitStore,
    spec: &WrongKeyLimitSpec,
    count_timeout: Duration,
    count_failed_logged_at_ms: &AtomicU64,
    client_ip: &str,
    wrong_key: Option<&str>,
    subject: Option<&str>,
) -> WrongKeyCount {
    if is_private_network_address(client_ip) {
        return WrongKeyCount::NotCounted;
    }

    let client = RateLimitClient::from_client_ip(client_ip);
    let now_ms = store.now_ms();
    let window_index = window_index_for(now_ms, spec.window_seconds);
    // The component's id in a hash tag, so both sets of a client share a slot.
    let subject_part = subject.map(|id| format!("{{{id}}}:")).unwrap_or_default();
    let key_for =
        |client: &str| format!("{}{subject_part}{client}:{window_index}", spec.key_prefix);
    let address_key = key_for(&client.address);
    let network_key = client.ipv6_network_64.as_deref().map(key_for);
    let ttl = spec
        .window_seconds
        .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);

    let counted = tokio::time::timeout(
        count_timeout,
        store.check_and_add_distinct(
            &address_key,
            network_key.as_deref(),
            wrong_key,
            spec.per_address,
            get_ipv6_network_rate_limit(spec.per_address),
            ttl,
        ),
    )
    .await;
    let refused = match counted {
        Ok(Ok(refused)) => refused,
        Ok(Err(error)) => {
            count_rate_limit_unavailable();
            log_count_failed(spec, count_failed_logged_at_ms, now_ms, &error.to_string());
            return WrongKeyCount::NotCounted;
        }
        Err(_) => {
            count_rate_limit_unavailable();
            log_count_failed(
                spec,
                count_failed_logged_at_ms,
                now_ms,
                "the counter did not answer in time",
            );
            return WrongKeyCount::NotCounted;
        }
    };
    // Each refusal counted by the limit's words (`ClientRateLimitCounter.countDifferent`).
    let (ipv6_network_64, is_first_refusal_in_window) = match refused {
        DistinctRefusal::Allowed => return WrongKeyCount::Allowed,
        DistinctRefusal::Address { first_in_window } => {
            count_rate_limit_refusal(spec.scope, RateLimitGranularity::Address);
            (None, first_in_window)
        }
        DistinctRefusal::Ipv6Network { first_in_window } => {
            count_rate_limit_refusal(spec.scope, RateLimitGranularity::Ipv6Network);
            (client.ipv6_network_64.clone(), first_in_window)
        }
    };
    // Once a window: the request that went over the limit.
    if is_first_refusal_in_window {
        let limit = ipv6_network_64.as_deref().map_or_else(
            || format!("{} limit", spec.scope),
            |network| format!("{} limit of {network}", spec.scope),
        );
        let (named, for_it) =
            subject.map_or((String::new(), ""), |id| (format!(" {id}"), " for it"));
        tracing::warn!(
            "{}: {client_ip} sent more than {} {}{named} in {} minutes, so its requests{for_it} are refused until the window ends ({limit})",
            spec.log_source,
            spec.per_address,
            spec.counted_keys,
            spec.window_seconds / 60,
        );
    }
    WrongKeyCount::Refused(WrongKeyRefusal {
        retry_after_seconds: seconds_until_window_end(now_ms, spec.window_seconds),
        ipv6_network_64,
        is_first_refusal_in_window,
    })
}

/// Logs a failed count, once a minute at most.
fn log_count_failed(spec: &WrongKeyLimitSpec, logged_at_ms: &AtomicU64, now_ms: u64, error: &str) {
    let last = logged_at_ms.load(Ordering::Relaxed);
    if last != 0 && now_ms.saturating_sub(last) < COUNT_FAILED_LOG_INTERVAL_MS {
        return;
    }
    if logged_at_ms
        .compare_exchange(last, now_ms.max(1), Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
    {
        tracing::warn!("{} ({error})", spec.count_failed_message);
    }
}

// ============================================================================
// Probe, Runner and AI agent keys, and the probe registration key
// ============================================================================

/// The window a client's different wrong component keys are counted in
/// (`WRONG_COMPONENT_KEY_WINDOW_SECONDS`).
pub const WRONG_COMPONENT_KEY_WINDOW_SECONDS: u64 = 15 * 60;

/// How many different wrong keys one address may present in a window, for one probe, one
/// Runner or one AI agent, or for the registration key (`WRONG_COMPONENT_KEYS_PER_ADDRESS`).
pub const WRONG_COMPONENT_KEYS_PER_ADDRESS: u64 = 10;

/// What a wrong component key's digest is made with: a key derived for this alone from the
/// installation's token signing key, so the same wrong key is one value in every app
/// process, and what the counter keeps says nothing of it (`WRONG_COMPONENT_KEY_DIGEST_LABEL`).
pub const WRONG_COMPONENT_KEY_DIGEST_LABEL: &str = "oneuptime-wrong-component-key-digest";

/// What a client refused for its wrong keys for one probe is told (`WRONG_PROBE_KEYS_MESSAGE`).
pub const WRONG_PROBE_KEYS_MESSAGE: &str = "This address has sent too many different wrong keys for this probe, so its requests for this probe are refused for now. Wait for the time in the Retry-After header, then send the key the probe has in OneUptime.";

/// What a client refused for its wrong keys for one Runner or AI agent is told
/// (`WRONG_AGENT_KEYS_MESSAGE`).
pub const WRONG_AGENT_KEYS_MESSAGE: &str = "This address has sent too many different wrong keys for this Runner, so its requests for this Runner are refused for now. Wait for the time in the Retry-After header, then send the key the Runner has in OneUptime.";

/// What a global AI agent is told, whose key is right (`GLOBAL_AI_AGENT_GONE_MESSAGE`): global
/// Runners do what it did. A Runner started with its ID and key logs it.
pub const GLOBAL_AI_AGENT_GONE_MESSAGE: &str = "This is a global AI agent, which OneUptime no longer uses: global Runners do its AI code fixes now. In the Admin Dashboard, open Settings > Global Runners, create a global Runner, and start this Runner with that Runner's ID and key instead.";

/// What a client refused for its wrong probe registration keys is told
/// (`WRONG_PROBE_REGISTRATION_KEYS_MESSAGE`).
pub const WRONG_PROBE_REGISTRATION_KEYS_MESSAGE: &str = "This address has sent too many different wrong probe registration keys, so its registrations are refused for now. Wait for the time in the Retry-After header, then register with the REGISTER_PROBE_KEY the OneUptime server is set to.";

/// How many (kind, component, client) entries [`RecentFailures`] holds at most
/// (`MAX_RECENT_FAILURE_CACHE_SIZE`).
const MAX_RECENT_FAILURES: usize = 10_000;

/// The longest text read as an id (`MAX_ID_LENGTH`), in UTF-16 units as JavaScript counts: a UUID
/// has 36, and a few more in the other spellings PostgreSQL reads.
pub const MAX_ID_LENGTH: usize = 64;

/// The kind of key a component presents (`ComponentKeyKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComponentKeyKind {
    /// A probe's own key, counted for that probe.
    Probe,
    /// A Runner's or an AI agent's own key, counted for that Runner or agent.
    Agent,
    /// `REGISTER_PROBE_KEY`, which registers a global probe: counted for the client alone.
    ProbeRegistration,
}

impl ComponentKeyKind {
    /// Node's name for the kind, which its digests and recent-failure entries carry.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::Agent => "agent",
            Self::ProbeRegistration => "probe registration",
        }
    }

    /// What a client refused for this kind of key is told.
    pub const fn refusal_message(self) -> &'static str {
        match self {
            Self::Probe => WRONG_PROBE_KEYS_MESSAGE,
            Self::Agent => WRONG_AGENT_KEYS_MESSAGE,
            Self::ProbeRegistration => WRONG_PROBE_REGISTRATION_KEYS_MESSAGE,
        }
    }

    const fn spec(self) -> WrongKeyLimitSpec {
        let (scope, counted_keys, key_prefix, count_failed_message) = match self {
            Self::Probe => (
                "wrong probe key",
                "different wrong keys for probe",
                "probe-key:wrong-keys:",
                "WrongComponentKeyLimit: the wrong probe key count failed, so those keys are compared without it",
            ),
            Self::Agent => (
                "wrong agent key",
                "different wrong keys for Runner or AI agent",
                "agent-key:wrong-keys:",
                "WrongComponentKeyLimit: the wrong agent key count failed, so those keys are compared without it",
            ),
            Self::ProbeRegistration => (
                "wrong probe registration key",
                "different wrong probe registration keys",
                "probe-registration-key:wrong-keys:",
                "WrongComponentKeyLimit: the wrong probe registration key count failed, so those keys are compared without it",
            ),
        };
        WrongKeyLimitSpec {
            scope,
            log_source: "WrongComponentKeyLimit",
            counted_keys,
            key_prefix,
            per_address: WRONG_COMPONENT_KEYS_PER_ADDRESS,
            window_seconds: WRONG_COMPONENT_KEY_WINDOW_SECONDS,
            count_failed_message,
        }
    }
}

/// What [`WrongComponentKeyLimit::check_before_lookup`] found of a request that presented a
/// component's id: whether its key is counted, and for whom. Handed back to
/// [`WrongComponentKeyLimit::check_component_key`] once the key was compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentKeyCheck {
    kind: ComponentKeyKind,
    client_ip: String,
    /// The component the key is counted for, in one spelling; `None` when it is not counted
    /// at all: a private network address, no id, or a counter that cannot be reached.
    subject: Option<String>,
}

impl ComponentKeyCheck {
    /// Whether a wrong key of this request is counted.
    pub fn is_counted(&self) -> bool {
        self.subject.is_some()
    }

    /// The component the key is counted for, in one spelling, when it is counted.
    pub fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }
}

/// The (kind, component, client) entries this process saw a countable wrong key for, with
/// the window it saw it in (`WrongComponentKeyLimit.recentFailureWindows`): a right key of
/// an entry not here skips the count after its lookup (the count before it still guards).
#[derive(Debug, Default)]
struct RecentFailures {
    windows: HashMap<String, u64>,
    order: std::collections::VecDeque<String>,
}

impl RecentFailures {
    fn record(&mut self, keys: &[String], window_index: u64) {
        for key in keys {
            if !self.windows.contains_key(key) && self.windows.len() >= MAX_RECENT_FAILURES {
                // Windows gone by first, then the oldest entry.
                self.windows.retain(|_, window| *window == window_index);
                self.order.retain(|entry| self.windows.contains_key(entry));
                while self.windows.len() >= MAX_RECENT_FAILURES {
                    let Some(oldest) = self.order.pop_front() else {
                        break;
                    };
                    self.windows.remove(&oldest);
                }
            }
            if self.windows.insert(key.clone(), window_index).is_none() {
                self.order.push_back(key.clone());
            }
        }
    }

    fn has(&mut self, keys: &[String], window_index: u64) -> bool {
        let mut found = false;
        for key in keys {
            match self.windows.get(key) {
                Some(window) if *window == window_index => found = true,
                Some(_) => {
                    self.windows.remove(key);
                    self.order.retain(|entry| entry != key);
                }
                None => {}
            }
        }
        found
    }
}

/// Wrong probe, Runner and AI agent keys, and wrong probe registration keys, counted for the
/// client that sends them (`WrongComponentKeyLimit`).
///
/// A probe's, a Runner's and an AI agent's key is counted for that one component, apart from
/// every other: a client guessing one probe's key is refused for that probe alone, and a
/// fleet behind one address, each holding its own key, never adds up to a refusal. A wrong
/// key is counted only for a component there is (an id nothing has can never be let in, so
/// nothing is kept for it), and only when it is text the repository does not ship (refused
/// before it is compared). `REGISTER_PROBE_KEY` is counted for the client alone.
///
/// A client over the limit is refused before its key is looked up
/// ([`Self::check_before_lookup`]), so its requests cost no database read and are answered
/// alike whatever key they carry; once the key is compared, [`Self::check_component_key`]
/// counts it, and refuses a client that went over the limit while its request was on the way.
pub struct WrongComponentKeyLimit {
    probe: WrongKeyLimit,
    agent: WrongKeyLimit,
    probe_registration: WrongKeyLimit,
    digest_key: [u8; 32],
    recent_failures: Mutex<RecentFailures>,
}

/// The digest key is a secret: never printed.
impl std::fmt::Debug for WrongComponentKeyLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WrongComponentKeyLimit")
            .field("probe", &self.probe)
            .field("agent", &self.agent)
            .field("probe_registration", &self.probe_registration)
            .finish_non_exhaustive()
    }
}

impl WrongComponentKeyLimit {
    /// The limits in `store` (the counter every server shares, in production), with wrong
    /// keys digested under a key derived from the installation's `token_signing_key`.
    pub fn new(store: Arc<dyn RateLimitStore>, token_signing_key: &str) -> Self {
        Self {
            probe: WrongKeyLimit::new(ComponentKeyKind::Probe.spec(), Arc::clone(&store)),
            agent: WrongKeyLimit::new(ComponentKeyKind::Agent.spec(), Arc::clone(&store)),
            probe_registration: WrongKeyLimit::new(
                ComponentKeyKind::ProbeRegistration.spec(),
                store,
            ),
            digest_key: derive_purpose_key(token_signing_key, WRONG_COMPONENT_KEY_DIGEST_LABEL),
            recent_failures: Mutex::new(RecentFailures::default()),
        }
    }

    /// The limits counted in this process alone, with a digest key of its own: for a state
    /// built without the shared counter (tests, a single process).
    pub fn in_memory() -> Self {
        Self::new(
            Arc::new(InMemoryRateLimitStore::new()),
            &ou_crypto::generate_password_salt(),
        )
    }

    /// Overrides how long a count may take before the key is compared without it.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_count_timeout(mut self, timeout: Duration) -> Self {
        self.probe.count_timeout = timeout;
        self.agent.count_timeout = timeout;
        self.probe_registration.count_timeout = timeout;
        self
    }

    /// The limit kept for `kind`.
    pub fn limit(&self, kind: ComponentKeyKind) -> &WrongKeyLimit {
        match kind {
            ComponentKeyKind::Probe => &self.probe,
            ComponentKeyKind::Agent => &self.agent,
            ComponentKeyKind::ProbeRegistration => &self.probe_registration,
        }
    }

    /// Before a probe's, a Runner's or an AI agent's key is looked up: `Err` with the refusal
    /// to answer the request with when `client_ip` is already over the limit for the
    /// component `component_id` names, else what the count after the lookup needs
    /// (`checkBeforeLookup`). Nothing is counted here: whether the key is wrong is not known
    /// yet.
    ///
    /// A key from a private network address, for anything that is not an id, or while the
    /// counter cannot be reached is not counted, and nothing is read to count it.
    pub async fn check_before_lookup(
        &self,
        kind: ComponentKeyKind,
        client_ip: &str,
        component_id: &str,
    ) -> Result<ComponentKeyCheck, WrongKeyRefusal> {
        let mut check = ComponentKeyCheck {
            kind,
            client_ip: client_ip.to_string(),
            subject: None,
        };
        if kind == ComponentKeyKind::ProbeRegistration || is_private_network_address(client_ip) {
            return Ok(check);
        }
        let Some(subject) = Self::canonical_id(component_id) else {
            return Ok(check);
        };
        match self
            .limit(kind)
            .count(client_ip, None, Some(&subject))
            .await
        {
            WrongKeyCount::Refused(refusal) => Err(refusal),
            WrongKeyCount::NotCounted => Ok(check),
            WrongKeyCount::Allowed => {
                check.subject = Some(subject);
                Ok(check)
            }
        }
    }

    /// Once the key a request presented for a component was compared: the refusal to answer
    /// it with when its client has sent too many different wrong keys for that component -
    /// the wrong key it presented counted first - or `None` (`checkComponentKey`).
    ///
    /// `presented_key` is the key as sent (`None` when it is not text); `is_key_right` says
    /// whether it is the component's. A wrong key is counted only when it is text the
    /// repository does not ship, and only for a component there is: `component_exists` is
    /// asked then, and only then.
    pub async fn check_component_key<F, Fut>(
        &self,
        check: &ComponentKeyCheck,
        presented_key: Option<&str>,
        is_key_right: bool,
        component_exists: F,
    ) -> Option<WrongKeyRefusal>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = bool>,
    {
        let subject = check.subject.as_deref()?;
        let limit = self.limit(check.kind);
        let window_index = window_index_for(limit.now_ms(), limit.spec.window_seconds);
        let entries = recent_failure_entries(check.kind, subject, &check.client_ip);
        let wrong_key = if is_key_right {
            // A right key is never counted, and the count before the lookup guarded it: the
            // count is asked again only where this process saw a wrong key for it this window.
            if !self.recent_failures.lock().has(&entries, window_index) {
                return None;
            }
            None
        } else {
            let presented = presented_key.filter(|key| is_countable(key))?;
            if !component_exists().await {
                return None;
            }
            self.recent_failures.lock().record(&entries, window_index);
            Some(self.digest_of(check.kind, subject, presented))
        };
        limit
            .check(&check.client_ip, wrong_key.as_deref(), Some(subject))
            .await
    }

    /// For a request that presented the probe registration key, once it was compared: the
    /// refusal to answer it with when `client_ip` has sent too many different wrong ones -
    /// the wrong key it presented counted first - or `None` (`checkRegistrationKey`).
    pub async fn check_registration_key(
        &self,
        client_ip: &str,
        presented_key: Option<&str>,
        is_key_right: bool,
    ) -> Option<WrongKeyRefusal> {
        if is_private_network_address(client_ip) {
            return None;
        }
        let kind = ComponentKeyKind::ProbeRegistration;
        let limit = self.limit(kind);
        let window_index = window_index_for(limit.now_ms(), limit.spec.window_seconds);
        let entries = recent_failure_entries(kind, "", client_ip);
        let wrong_key = if is_key_right {
            if !self.recent_failures.lock().has(&entries, window_index) {
                return None;
            }
            None
        } else {
            let presented = presented_key.filter(|key| is_countable(key))?;
            self.recent_failures.lock().record(&entries, window_index);
            Some(self.digest_of(kind, "", presented))
        };
        limit.check(client_ip, wrong_key.as_deref(), None).await
    }

    /// What the counter keeps of a wrong key (`digestOf`): an HMAC-SHA256 of the kind of key,
    /// the component it was presented for and the key, under a key of the installation's own.
    pub fn digest_of(&self, kind: ComponentKeyKind, subject: &str, presented_key: &str) -> String {
        let message = format!("{}\n{subject}\n{presented_key}", kind.as_str());
        hex::encode(hmac_sha256_bytes(&self.digest_key, message.as_bytes()))
    }

    /// One spelling of an id, whichever a request used (`canonicalId`): trimmed, in lower
    /// case, without braces, with its hyphens where they belong; `None` for anything that is
    /// not an id. PostgreSQL reads an id in any case, with or without braces and hyphens, so a
    /// client must not get a new count for each spelling of one component's id.
    pub fn canonical_id(id: &str) -> Option<String> {
        if id.encode_utf16().count() > MAX_ID_LENGTH {
            return None;
        }
        let lower = ou_config::js::trim(id).to_lowercase();
        let unbraced = lower
            .strip_prefix('{')
            .and_then(|inner| inner.strip_suffix('}'))
            .unwrap_or(&lower);
        let compact: String = unbraced.split('-').collect();
        let is_id = compact.len() == 32
            && compact
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        is_id.then(|| {
            [
                &compact[..8],
                &compact[8..12],
                &compact[12..16],
                &compact[16..20],
                &compact[20..],
            ]
            .join("-")
        })
    }

    /// A refused request's answer (`answerRefusal`): 429, when the client may try again in
    /// `Retry-After`, and what to do in the body.
    #[cfg(any(test, feature = "testkit"))]
    pub fn refusal_response(kind: ComponentKeyKind, refusal: &WrongKeyRefusal) -> Response<Body> {
        build_rate_limit_response(
            StatusCode::TOO_MANY_REQUESTS,
            kind.refusal_message(),
            Some(refusal.retry_after_seconds),
        )
    }
}

/// Whether a wrong key is counted (`isCountable`): text the repository does not ship.
/// Anything else is refused before it is compared, and can never be right.
fn is_countable(presented_key: &str) -> bool {
    !is_shipped_secret_value(Some(presented_key))
}

/// The recent-failure entries of a key: `<kind>:<subject>:<address>`, and for an IPv6 client
/// `<kind>:<subject>:<its /64>` as well.
fn recent_failure_entries(kind: ComponentKeyKind, subject: &str, client_ip: &str) -> Vec<String> {
    let client = RateLimitClient::from_client_ip(client_ip);
    let mut entries = vec![format!("{}:{subject}:{}", kind.as_str(), client.address)];
    if let Some(network) = client.ipv6_network_64 {
        entries.push(format!("{}:{subject}:{network}", kind.as_str()));
    }
    entries
}
