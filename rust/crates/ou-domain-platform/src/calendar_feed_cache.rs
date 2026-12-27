//! The calendar feeds' caches (`OnCallCalendarFeedCache`): a feed's rendered
//! body, kept for the 300 s its `Cache-Control` promises, and the last body
//! that rendered for it, kept a day and served with `Warning: 110` when a
//! render fails or finds every render slot taken.
//!
//! Both are kept in Valkey where the server has one (Node's `GlobalCache`,
//! under its namespace), so every process of the cluster reads the same copy.
//! While Valkey cannot be read or written, and on a server without one (where
//! this process is the whole cluster), they are kept in this process, bounded
//! by entries and by bytes as Node's fallback tier was: the in-process tier is
//! never read before Valkey, so a newer copy kept there is never hidden.
//!
//! What a body is kept under is everything it is rendered from
//! ([`FeedCacheKeys`]): the feed (its kind, its link's token hash, its schedule
//! filter and window), each schedule with its `shiftConfigVersion`, the clock its
//! person chose, and the UTC day. A schedule edited (its version moves on), a link
//! rotated (its hash changes), a person put on or taken off a schedule (the set
//! changes), another clock chosen, the window rolling at midnight: each is a key
//! nothing is kept under, so the next poll renders. Who may read a feed at all (the
//! feed on, the plan, the owner still a member) is decided before either cache is
//! read.
//!
//! The last good body is kept under the feed and the sorted set of its
//! schedules' ids alone: a roster edit or a new day still finds it, and a body
//! rendered while a person was on schedules {A, B} is never served once they
//! are off B. Its render keeps to those schedules, so it holds nothing else.
//!
//! Each schedule's shifts over a window are kept for an hour as well
//! ([`segments_key`]: the schedule, its `shiftConfigVersion` and the window), and
//! shared by every feed that reads the schedule: its members' personal feeds,
//! its own feed and its project's. A schedule another fetch of this process is
//! working out is waited for, not worked out again
//! ([`CalendarFeedCache::claim_segments`]).
//!
//! A scheduled maintenance calendar is kept for its 300 s too, under its own
//! namespace and Node's key (`MaintenanceCalendarFeedCache`,
//! [`maintenance_key`]): the link, when its token was minted and the UTC day;
//! one render of a key is shared by the requests that arrive while it runs.

use crate::oncall_calendar_feed::{ScheduleSegments, SCHEDULE_CACHE_TTL};
use crate::state::{CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::CacheBackend;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// What every key is kept under in Valkey (`ON_CALL_CALENDAR_FEED_CACHE_NAMESPACE`,
/// written `<namespace>-<key>` as `GlobalCache` writes it).
pub const CALENDAR_FEED_CACHE_NAMESPACE: &str = "oncall-calendar";
/// What a maintenance calendar is kept under (`MAINTENANCE_CALENDAR_CACHE_NAMESPACE`).
pub const MAINTENANCE_CALENDAR_CACHE_NAMESPACE: &str = "maintenance-calendar";
/// A maintenance calendar above this is served but not kept
/// (`MAX_CACHED_MAINTENANCE_CALENDAR_BYTES`).
pub const MAX_CACHED_MAINTENANCE_CALENDAR_BYTES: usize = 2 * 1024 * 1024;
/// How long a rendered body is kept (`BODY_CACHE_TTL_SECONDS`): what `Cache-Control` promises.
pub const BODY_CACHE_TTL: Duration = Duration::from_secs(300);
/// How long the last body that rendered is kept (`LAST_GOOD_TTL_SECONDS`).
pub const LAST_GOOD_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// A body above this is served but not kept (`MAX_CACHED_BODY_BYTES`).
pub const MAX_CACHED_BODY_BYTES: usize = 2 * 1024 * 1024;
/// A last good body above this is not kept (`MAX_CACHED_LAST_GOOD_BYTES`).
pub const MAX_CACHED_LAST_GOOD_BYTES: usize = 8 * 1024 * 1024;
/// One schedule's shifts above this are not kept (`MAX_CACHED_SEGMENT_BYTES`).
pub const MAX_CACHED_SEGMENT_BYTES: usize = 8 * 1024 * 1024;
/// At most how many entries each in-process tier holds (`MEMORY_MAX_ENTRIES`).
pub const MEMORY_MAX_ENTRIES: usize = 500;
/// At most how many bytes each in-process tier holds (`MEMORY_MAX_BYTES`).
pub const MEMORY_MAX_BYTES: usize = 32 * 1024 * 1024;

/// A rendered feed as a response is made of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedCalendarBody {
    /// The serialized RFC 5545 body.
    pub body: String,
    /// Its strong, quoted `ETag`.
    pub etag: String,
    /// What its `Last-Modified` says.
    pub last_modified: DateTime<Utc>,
    /// Whether its render left events out (`lastRenderTruncated`). Node kept no such
    /// thing, and so recorded every fetch served from its cache as not shortened, even
    /// when the body it served was.
    #[serde(default)]
    pub truncated: bool,
}

/// The keys one fetch of a feed reads and keeps its bodies under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedCacheKeys {
    /// The body cache's (`buildBodyCacheKey`): the feed, its schedules' versions, the UTC day.
    pub body: String,
    /// The last good body's (`buildLastGoodCacheKey`): the feed and its schedules' ids.
    pub last_good: String,
}

impl FeedCacheKeys {
    /// The keys of `feed` fetched with its link's `token_hash` at `now`, rendered from
    /// `schedules`, narrowed to `schedule_filter` (a personal feed's `?schedule=`).
    pub fn new(
        feed: &CalendarFeedRecord,
        token_hash: &str,
        schedule_filter: Option<&str>,
        past_days: u32,
        future_days: u32,
        schedules: &[CalendarFeedSchedule],
        now: DateTime<Utc>,
    ) -> Self {
        // `buildFeedIdentityKey`: everything that identifies the feed, nothing that changes
        // with its roster.
        let (kind, filters) = match feed.kind {
            CalendarFeedKind::OnCallUser => (
                "personal",
                format!(
                    "s={};c={}",
                    schedule_filter.unwrap_or_default(),
                    u8::from(feed.include_covering_shifts)
                ),
            ),
            CalendarFeedKind::OnCallSchedule => ("schedule", gap_filters(feed)),
            CalendarFeedKind::OnCallProject => ("project", gap_filters(feed)),
            CalendarFeedKind::ScheduledMaintenanceProject => ("maintenance", String::new()),
        };
        let identity = format!("{kind}:{token_hash}:{filters}:w={past_days}/{future_days}");

        let mut versions: Vec<String> = schedules
            .iter()
            .map(|schedule| format!("{}@{}", schedule.id, schedule.shift_config_version))
            .collect();
        versions.sort();
        let day = now.format("%Y-%m-%d");
        let body = format!(
            "{identity}:{}:{day}",
            digest(&versions.join(","), KEY_DIGEST_CHARS)
        );

        let mut ids: Vec<&str> = schedules
            .iter()
            .map(|schedule| schedule.id.as_str())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let last_good = format!("{identity}:{}", digest(&ids.join(","), KEY_DIGEST_CHARS));

        Self {
            body: format!("body:{}", digest(&body, STORED_KEY_DIGEST_CHARS)),
            last_good: format!("lastgood:{}", digest(&last_good, STORED_KEY_DIGEST_CHARS)),
        }
    }

    /// The keys of a personal feed whose person chose the 12-hour clock. The last good body is
    /// kept under the same key on both clocks: one on the other clock is better than none.
    #[must_use]
    pub fn on_twelve_hour_clock(self) -> Self {
        Self {
            body: format!("{}:12h", self.body),
            ..self
        }
    }
}

/// Whether a shared feed shows its gaps, and the shortest it shows.
fn gap_filters(feed: &CalendarFeedRecord) -> String {
    format!(
        "g={};m={}",
        u8::from(feed.include_coverage_gaps),
        feed.minimum_gap_minutes
    )
}

/// What one schedule's shifts over `[window_start, window_end)` are kept under
/// (`loadScheduleSegmentsBatch`'s `${shiftConfigVersion}:${start}:${end}`, with the
/// schedule, as `getOrRenderScheduleSegmentsBatch` keys it): any change to who is on call
/// in it moves its version on, so nothing kept outlives one.
pub fn segments_key(
    schedule_id: &str,
    shift_config_version: i64,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> String {
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let key = format!(
        "{shift_config_version}:{}:{}",
        iso(window_start),
        iso(window_end)
    );
    format!(
        "seg:{}",
        digest(&format!("{schedule_id}|{key}"), STORED_KEY_DIGEST_CHARS)
    )
}

/// What a maintenance calendar link's calendar is kept under (`getTeamCalendarCacheKey`):
/// the link, when its token was minted (a regenerated link is a new key) and the UTC day
/// (the window rolls daily). Never the token, nor its hash.
pub fn maintenance_key(feed: &CalendarFeedRecord, now: DateTime<Utc>) -> String {
    format!(
        "team:{}:{}:{}",
        feed.id,
        feed.rotated_at.timestamp_millis(),
        now.format("%Y-%m-%d")
    )
}

/// `OnCallCalendarFeedRenderer.digestOf`: the hex characters of a key's parts.
const KEY_DIGEST_CHARS: usize = 24;
/// `OnCallCalendarFeedCache.digest`: the hex characters of a stored key.
const STORED_KEY_DIGEST_CHARS: usize = 40;

fn digest(value: &str, chars: usize) -> String {
    let mut hex = hex::encode(Sha256::digest(value.as_bytes()));
    hex.truncate(chars);
    hex
}

/// Where a render another fetch of this process is doing stands: `None` while it runs, then
/// what it made, `None` in that when it failed.
type Outcome<T> = Option<Option<T>>;

/// The renders this process is doing, by key (`inFlightRenders`, `inFlight`).
type InFlight<T> = Arc<Mutex<HashMap<String, watch::Receiver<Outcome<T>>>>>;

/// Who does a render: this fetch, or another of this process already doing it.
#[derive(Debug)]
pub enum RenderClaim<T> {
    /// This fetch: it tells whoever waits with [`RenderTicket::finish`].
    Mine(RenderTicket<T>),
    /// Another fetch of this process: wait for it with [`CalendarFeedCache::joined`].
    Theirs(watch::Receiver<Outcome<T>>),
}

/// A render this fetch does. Dropped unfinished, whoever waits for it is told it failed.
#[derive(Debug)]
pub struct RenderTicket<T> {
    key: String,
    sender: watch::Sender<Outcome<T>>,
    in_flight: InFlight<T>,
}

impl<T: Clone> RenderTicket<T> {
    /// Tells whoever waits what was made, `None` when it could not be.
    pub fn finish(self, made: Option<&T>) {
        self.sender.send_replace(Some(made.cloned()));
    }
}

impl<T> Drop for RenderTicket<T> {
    fn drop(&mut self) {
        self.in_flight.lock().remove(&self.key);
    }
}

/// Who does the render of `key`: this fetch, unless another of this process already is.
fn claim<T>(in_flight: &InFlight<T>, key: &str) -> RenderClaim<T> {
    let mut working = in_flight.lock();
    if let Some(theirs) = working.get(key) {
        return RenderClaim::Theirs(theirs.clone());
    }
    let (sender, receiver) = watch::channel(None);
    working.insert(key.to_string(), receiver);
    RenderClaim::Mine(RenderTicket {
        key: key.to_string(),
        sender,
        in_flight: Arc::clone(in_flight),
    })
}

/// The feeds' bodies, last good bodies and schedules' shifts, and the maintenance calendars,
/// in Valkey or in this process.
pub struct CalendarFeedCache {
    shared: Option<Arc<dyn CacheBackend>>,
    bodies: Mutex<MemoryStringStore>,
    last_good: Mutex<MemoryStringStore>,
    segments: Mutex<MemoryStringStore>,
    segments_in_flight: InFlight<ScheduleSegments>,
    maintenance: Mutex<MemoryStringStore>,
    maintenance_in_flight: InFlight<CachedCalendarBody>,
}

impl fmt::Debug for CalendarFeedCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarFeedCache")
            .field("is_shared", &self.shared.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for CalendarFeedCache {
    fn default() -> Self {
        Self::in_process()
    }
}

impl CalendarFeedCache {
    /// Kept in this process only: a server without Valkey, where it is the whole cluster.
    pub fn in_process() -> Self {
        Self {
            shared: None,
            bodies: Mutex::new(MemoryStringStore::new(MEMORY_MAX_ENTRIES, MEMORY_MAX_BYTES)),
            last_good: Mutex::new(MemoryStringStore::new(MEMORY_MAX_ENTRIES, MEMORY_MAX_BYTES)),
            segments: Mutex::new(MemoryStringStore::new(MEMORY_MAX_ENTRIES, MEMORY_MAX_BYTES)),
            segments_in_flight: Arc::new(Mutex::new(HashMap::new())),
            maintenance: Mutex::new(MemoryStringStore::new(MEMORY_MAX_ENTRIES, MEMORY_MAX_BYTES)),
            maintenance_in_flight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Kept in `cache`, which every process of the cluster reads, and in this process
    /// while it cannot be reached.
    pub fn shared(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            shared: Some(cache),
            ..Self::in_process()
        }
    }

    /// Whether the bodies are kept where every process reads them.
    pub fn is_shared(&self) -> bool {
        self.shared.is_some()
    }

    /// The body kept under `key`, if one is.
    pub async fn body(&self, key: &str) -> Option<CachedCalendarBody> {
        parse(
            self.read(CALENDAR_FEED_CACHE_NAMESPACE, key, &self.bodies)
                .await,
        )
    }

    /// Keeps `value` under `key` for [`BODY_CACHE_TTL`]; one over
    /// [`MAX_CACHED_BODY_BYTES`] is not kept (`setBody`).
    pub async fn keep_body(&self, key: &str, value: &CachedCalendarBody) -> bool {
        self.keep(
            key,
            value,
            MAX_CACHED_BODY_BYTES,
            BODY_CACHE_TTL,
            &self.bodies,
        )
        .await
    }

    /// The last good body kept under `key`, if one is.
    pub async fn last_good(&self, key: &str) -> Option<CachedCalendarBody> {
        parse(
            self.read(CALENDAR_FEED_CACHE_NAMESPACE, key, &self.last_good)
                .await,
        )
    }

    /// Keeps `value` as the last good body under `key` for [`LAST_GOOD_TTL`]; one over
    /// [`MAX_CACHED_LAST_GOOD_BYTES`] is not kept (`setLastGood`).
    pub async fn keep_last_good(&self, key: &str, value: &CachedCalendarBody) -> bool {
        self.keep(
            key,
            value,
            MAX_CACHED_LAST_GOOD_BYTES,
            LAST_GOOD_TTL,
            &self.last_good,
        )
        .await
    }

    /// One schedule's shifts kept under `key` ([`segments_key`]), if they are.
    pub async fn schedule_segments(&self, key: &str) -> Option<ScheduleSegments> {
        serde_json::from_str(
            &self
                .read(CALENDAR_FEED_CACHE_NAMESPACE, key, &self.segments)
                .await?,
        )
        .ok()
    }

    /// Keeps one schedule's shifts under `key` for [`SCHEDULE_CACHE_TTL`]; over
    /// [`MAX_CACHED_SEGMENT_BYTES`] they are not kept.
    pub async fn keep_schedule_segments(&self, key: &str, value: &ScheduleSegments) -> bool {
        let Ok(serialized) = serde_json::to_string(value) else {
            return false;
        };
        if serialized.len() > MAX_CACHED_SEGMENT_BYTES {
            tracing::debug!(
                bytes = serialized.len(),
                "a schedule's on-call shifts are too many to keep"
            );
            return false;
        }
        self.write(
            CALENDAR_FEED_CACHE_NAMESPACE,
            key,
            serialized,
            SCHEDULE_CACHE_TTL,
            &self.segments,
        )
        .await;
        true
    }

    /// Who works out the schedule kept under `key`: this fetch, unless another of this
    /// process already is.
    pub fn claim_segments(&self, key: &str) -> RenderClaim<ScheduleSegments> {
        claim(&self.segments_in_flight, key)
    }

    /// The maintenance calendar kept under `key` ([`maintenance_key`]), if one is.
    pub async fn maintenance_body(&self, key: &str) -> Option<CachedCalendarBody> {
        parse(
            self.read(MAINTENANCE_CALENDAR_CACHE_NAMESPACE, key, &self.maintenance)
                .await,
        )
    }

    /// Keeps a maintenance calendar under `key` for [`BODY_CACHE_TTL`], what its
    /// `Cache-Control` promises; one over [`MAX_CACHED_MAINTENANCE_CALENDAR_BYTES`] is not kept.
    pub async fn keep_maintenance_body(&self, key: &str, value: &CachedCalendarBody) -> bool {
        if value.body.len() > MAX_CACHED_MAINTENANCE_CALENDAR_BYTES {
            return false;
        }
        let Ok(serialized) = serde_json::to_string(value) else {
            return false;
        };
        self.write(
            MAINTENANCE_CALENDAR_CACHE_NAMESPACE,
            key,
            serialized,
            BODY_CACHE_TTL,
            &self.maintenance,
        )
        .await;
        true
    }

    /// Who renders the maintenance calendar of `key`: this fetch, unless another of this
    /// process already is.
    pub fn claim_maintenance(&self, key: &str) -> RenderClaim<CachedCalendarBody> {
        claim(&self.maintenance_in_flight, key)
    }

    /// What the fetch doing a render made; `None` when it failed.
    pub async fn joined<T: Clone>(mut working: watch::Receiver<Outcome<T>>) -> Option<T> {
        match working.wait_for(Option::is_some).await {
            Ok(outcome) => outcome.clone().flatten(),
            Err(_) => None,
        }
    }

    /// Forgets what this process keeps (`clearInProcessState`). For tests: a running
    /// server has no reason to.
    pub fn clear_in_process_state(&self) {
        self.bodies.lock().clear();
        self.last_good.lock().clear();
        self.segments.lock().clear();
        self.segments_in_flight.lock().clear();
        self.maintenance.lock().clear();
        self.maintenance_in_flight.lock().clear();
    }

    async fn keep(
        &self,
        key: &str,
        value: &CachedCalendarBody,
        max_bytes: usize,
        ttl: Duration,
        memory: &Mutex<MemoryStringStore>,
    ) -> bool {
        if value.body.len() > max_bytes {
            // A feed never kept looks like one kept and busy, but renders on every poll.
            tracing::debug!(
                bytes = value.body.len(),
                max_bytes,
                "a calendar feed body is too large to keep"
            );
            return false;
        }
        let Ok(serialized) = serde_json::to_string(value) else {
            return false;
        };
        self.write(CALENDAR_FEED_CACHE_NAMESPACE, key, serialized, ttl, memory)
            .await;
        true
    }

    async fn read(
        &self,
        namespace: &str,
        key: &str,
        memory: &Mutex<MemoryStringStore>,
    ) -> Option<String> {
        if let Some(shared) = &self.shared {
            match shared.get(&format!("{namespace}-{key}")).await {
                Ok(value) => return value,
                // No key in the message: keys are digests of token hashes.
                Err(err) => {
                    tracing::debug!(%err, "calendar feed cache read failed, using this process's copy")
                }
            }
        }
        memory.lock().get(key, Instant::now())
    }

    async fn write(
        &self,
        namespace: &str,
        key: &str,
        value: String,
        ttl: Duration,
        memory: &Mutex<MemoryStringStore>,
    ) {
        if let Some(shared) = &self.shared {
            match shared
                .set(&format!("{namespace}-{key}"), value.clone(), ttl)
                .await
            {
                Ok(()) => return,
                Err(err) => {
                    tracing::debug!(%err, "calendar feed cache write failed, keeping it in this process")
                }
            }
        }
        memory.lock().set(key, value, ttl, Instant::now());
    }
}

/// A corrupt or foreign entry is a miss, never an error (`deserializeBody`).
fn parse(raw: Option<String>) -> Option<CachedCalendarBody> {
    serde_json::from_str(&raw?).ok()
}

struct MemoryEntry {
    value: String,
    order: u64,
    expires_at: Instant,
}

/// The in-process tier (`MemoryStringStore`): bounded by entries and by bytes, the
/// oldest entry going first, and swept of expired entries on every write, since
/// nothing reads it while Valkey answers.
struct MemoryStringStore {
    entries: HashMap<String, MemoryEntry>,
    oldest_first: BTreeMap<u64, String>,
    next_order: u64,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl MemoryStringStore {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            oldest_first: BTreeMap::new(),
            next_order: 0,
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    fn set(&mut self, key: &str, value: String, ttl: Duration, now: Instant) {
        self.delete(key);
        let bytes = value.len();
        // A single value over the whole budget is not worth evicting for.
        if bytes > self.max_bytes {
            return;
        }
        self.sweep_expired(now);
        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.bytes.saturating_add(bytes) > self.max_bytes)
        {
            let Some((_, oldest)) = self.oldest_first.pop_first() else {
                break;
            };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(entry.value.len());
            }
        }
        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        self.oldest_first.insert(order, key.to_string());
        self.entries.insert(
            key.to_string(),
            MemoryEntry {
                value,
                order,
                expires_at: now + ttl,
            },
        );
        self.bytes = self.bytes.saturating_add(bytes);
    }

    fn get(&mut self, key: &str, now: Instant) -> Option<String> {
        let entry = self.entries.get(key)?;
        if now > entry.expires_at {
            self.delete(key);
            return None;
        }
        Some(entry.value.clone())
    }

    fn delete(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.oldest_first.remove(&entry.order);
            self.bytes = self.bytes.saturating_sub(entry.value.len());
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.oldest_first.clear();
        self.bytes = 0;
    }

    fn sweep_expired(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, entry)| now > entry.expires_at)
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            self.delete(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn store(max_entries: usize, max_bytes: usize) -> MemoryStringStore {
        MemoryStringStore::new(max_entries, max_bytes)
    }

    #[test]
    fn the_in_process_tier_keeps_to_its_entries_and_bytes_oldest_first() {
        let now = Instant::now();
        let ttl = Duration::from_secs(60);
        let mut memory = store(2, 10);
        memory.set("a", "aaaa".to_string(), ttl, now);
        memory.set("b", "bbbb".to_string(), ttl, now);
        // A third entry: the oldest goes.
        memory.set("c", "cccc".to_string(), ttl, now);
        assert_eq!(memory.get("a", now), None);
        assert_eq!(memory.get("b", now).as_deref(), Some("bbbb"));
        assert_eq!(memory.bytes, 8);
        // Over the bytes: the oldest go until it fits.
        memory.set("d", "dddddddd".to_string(), ttl, now);
        assert_eq!(memory.get("b", now), None);
        assert_eq!(memory.get("c", now), None);
        assert_eq!(memory.get("d", now).as_deref(), Some("dddddddd"));
        assert_eq!(memory.bytes, 8);
        // A value over the whole budget is not kept, and evicts nothing.
        memory.set("e", "e".repeat(11), ttl, now);
        assert_eq!(memory.get("e", now), None);
        assert_eq!(memory.get("d", now).as_deref(), Some("dddddddd"));
        // Writing a key again replaces it.
        memory.set("d", "dd".to_string(), ttl, now);
        assert_eq!(memory.bytes, 2);
        assert_eq!(memory.entries.len(), 1);
        assert_eq!(memory.oldest_first.len(), 1);
    }

    #[test]
    fn the_in_process_tier_lets_entries_run_out() {
        let now = Instant::now();
        let mut memory = store(10, 100);
        memory.set("short", "s".to_string(), Duration::from_secs(1), now);
        memory.set("long", "l".to_string(), Duration::from_secs(60), now);
        let later = now + Duration::from_secs(2);
        assert_eq!(memory.get("short", later), None);
        assert_eq!(memory.get("long", later).as_deref(), Some("l"));
        // A write sweeps what ran out, though nothing read it.
        memory.set("again", "a".to_string(), Duration::from_secs(1), now);
        let much_later = now + Duration::from_secs(120);
        memory.set("new", "n".to_string(), Duration::from_secs(60), much_later);
        assert_eq!(memory.entries.len(), 1);
        assert_eq!(memory.bytes, 1);
        memory.clear();
        assert_eq!((memory.entries.len(), memory.bytes), (0, 0));
    }

    fn feed(kind: CalendarFeedKind) -> CalendarFeedRecord {
        CalendarFeedRecord {
            id: "feed".to_string(),
            kind,
            project_id: "project".to_string(),
            user_id: None,
            schedule_id: None,
            calendar_name: String::new(),
            is_enabled: true,
            plan_enabled: true,
            owner_is_project_member: true,
            include_covering_shifts: true,
            include_coverage_gaps: false,
            minimum_gap_minutes: 60,
            rotate_when_member_leaves: false,
            encrypted_token: String::new(),
            token_hash: "hash".to_string(),
            token_hint: String::new(),
            rotated_at: DateTime::<Utc>::MIN_UTC,
            previous_token_hash: None,
            previous_token_expires_at: None,
            past_days: 2,
            future_days: 90,
            refresh_interval: "PT1H".to_string(),
            last_modified: DateTime::<Utc>::MIN_UTC,
            fetch_count: 0,
            last_fetched_at: None,
            last_fetched_client: None,
            last_render_truncated: false,
            simulate_render_error: false,
            simulate_render_delay_ms: 0,
        }
    }

    fn schedule(id: &str, version: i64) -> CalendarFeedSchedule {
        CalendarFeedSchedule {
            id: id.to_string(),
            shift_config_version: version,
            name: id.to_string(),
            timezone: None,
        }
    }

    #[test]
    fn a_body_is_kept_under_the_feed_its_schedules_versions_and_the_day() {
        let now = Utc.with_ymd_and_hms(2026, 3, 10, 12, 0, 0).single();
        let Some(now) = now else {
            return;
        };
        let personal = feed(CalendarFeedKind::OnCallUser);
        let keys = |filter: Option<&str>, schedules: &[CalendarFeedSchedule], at| {
            FeedCacheKeys::new(&personal, "hash", filter, 2, 90, schedules, at)
        };
        let ab = [schedule("a", 1), schedule("b", 4)];
        let base = keys(None, &ab, now);
        assert!(base.body.starts_with("body:") && base.body.len() == 45);
        assert!(base.last_good.starts_with("lastgood:") && base.last_good.len() == 49);

        // The order the schedules come in changes nothing.
        assert_eq!(keys(None, &[schedule("b", 4), schedule("a", 1)], now), base);
        // A later time of the same UTC day: the same keys.
        assert_eq!(keys(None, &ab, now + chrono::Duration::hours(11)), base);

        // A schedule edited: a new body key, the same last good one.
        let edited = keys(None, &[schedule("a", 2), schedule("b", 4)], now);
        assert_ne!(edited.body, base.body);
        assert_eq!(edited.last_good, base.last_good);
        // Its person chose the 12-hour clock: the same.
        let twelve_hour = keys(None, &ab, now).on_twelve_hour_clock();
        assert_ne!(twelve_hour.body, base.body);
        assert_eq!(twelve_hour.last_good, base.last_good);
        // The next UTC day: the same.
        let tomorrow = keys(None, &ab, now + chrono::Duration::hours(12));
        assert_ne!(tomorrow.body, base.body);
        assert_eq!(tomorrow.last_good, base.last_good);

        // Off a schedule: neither key is the same.
        let off_b = keys(None, &[schedule("a", 1)], now);
        assert_ne!(off_b.body, base.body);
        assert_ne!(off_b.last_good, base.last_good);

        // Another link, filter, window or kind of feed: neither key is the same.
        let rotated = FeedCacheKeys::new(&personal, "other", None, 2, 90, &ab, now);
        let filtered = keys(Some("a"), &ab, now);
        let wider = FeedCacheKeys::new(&personal, "hash", None, 2, 91, &ab, now);
        let mut no_covering = personal.clone();
        no_covering.include_covering_shifts = false;
        let not_covering = FeedCacheKeys::new(&no_covering, "hash", None, 2, 90, &ab, now);
        let shared = FeedCacheKeys::new(
            &feed(CalendarFeedKind::OnCallProject),
            "hash",
            None,
            2,
            90,
            &ab,
            now,
        );
        for other in [rotated, filtered, wider, not_covering, shared] {
            assert_ne!(other.body, base.body);
            assert_ne!(other.last_good, base.last_good);
        }

        // A shared feed's gaps, and the shortest it shows, are part of what it is (`g=`, `m=`).
        let project = feed(CalendarFeedKind::OnCallProject);
        let shared_keys =
            |record: &CalendarFeedRecord| FeedCacheKeys::new(record, "hash", None, 2, 90, &ab, now);
        let mut gaps = project.clone();
        gaps.include_coverage_gaps = true;
        let mut longer = gaps.clone();
        longer.minimum_gap_minutes = 120;
        let plain = shared_keys(&project);
        for other in [shared_keys(&gaps), shared_keys(&longer)] {
            assert_ne!(other.body, plain.body);
            assert_ne!(other.last_good, plain.last_good);
        }
        assert_ne!(shared_keys(&gaps).body, shared_keys(&longer).body);
    }

    #[test]
    fn a_schedules_shifts_are_kept_under_its_version_and_the_window() {
        let (Some(start), Some(end)) = (
            Utc.with_ymd_and_hms(2026, 3, 8, 0, 0, 0).single(),
            Utc.with_ymd_and_hms(2026, 6, 9, 0, 0, 0).single(),
        ) else {
            return;
        };
        let key = segments_key("a", 3, start, end);
        assert!(key.starts_with("seg:") && key.len() == 44);
        assert_eq!(segments_key("a", 3, start, end), key);
        for other in [
            segments_key("b", 3, start, end),
            segments_key("a", 4, start, end),
            segments_key("a", 3, start + chrono::Duration::days(1), end),
            segments_key("a", 3, start, end + chrono::Duration::days(1)),
        ] {
            assert_ne!(other, key);
        }
    }

    fn segments(id: &str) -> ScheduleSegments {
        ScheduleSegments {
            schedule_id: id.to_string(),
            schedule_name: "Primary".to_string(),
            schedule_timezone: None,
            project_id: "project".to_string(),
            shift_config_version: 1,
            last_modified_at: DateTime::<Utc>::MIN_UTC,
            truncated: false,
            shifts: Vec::new(),
            envelope: Vec::new(),
            envelope_truncated: false,
        }
    }

    #[tokio::test]
    async fn a_schedule_another_fetch_works_out_is_waited_for() -> Result<(), String> {
        let cache = CalendarFeedCache::in_process();
        assert!(cache.keep_schedule_segments("seg:a", &segments("a")).await);
        assert_eq!(cache.schedule_segments("seg:a").await, Some(segments("a")));
        assert_eq!(cache.schedule_segments("seg:b").await, None);

        // The first fetch works it out; the next waits and is handed what it worked out.
        let RenderClaim::Mine(mine) = cache.claim_segments("seg:b") else {
            return Err("nobody was working it out".to_string());
        };
        let RenderClaim::Theirs(waiting) = cache.claim_segments("seg:b") else {
            return Err("it is being worked out".to_string());
        };
        mine.finish(Some(&segments("b")));
        assert_eq!(
            CalendarFeedCache::joined(waiting).await,
            Some(segments("b"))
        );
        // Done: the next fetch works it out again, unless it was kept.
        let RenderClaim::Mine(again) = cache.claim_segments("seg:b") else {
            return Err("nobody is working it out".to_string());
        };
        let RenderClaim::Theirs(failing) = cache.claim_segments("seg:b") else {
            return Err("it is being worked out".to_string());
        };
        // A fetch that could not work it out tells whoever waits so.
        drop(again);
        assert_eq!(CalendarFeedCache::joined(failing).await, None);
        cache.clear_in_process_state();
        assert_eq!(cache.schedule_segments("seg:a").await, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_maintenance_calendar_is_kept_under_its_link_its_minting_and_the_day(
    ) -> Result<(), String> {
        let (Some(now), Some(minted)) = (
            Utc.with_ymd_and_hms(2026, 3, 10, 12, 0, 0).single(),
            Utc.with_ymd_and_hms(2026, 3, 1, 8, 30, 0).single(),
        ) else {
            return Err("dates".to_string());
        };
        let mut link = feed(CalendarFeedKind::ScheduledMaintenanceProject);
        link.rotated_at = minted;
        let key = maintenance_key(&link, now);
        assert_eq!(
            key,
            format!("team:feed:{}:2026-03-10", minted.timestamp_millis())
        );
        // Later the same UTC day: the same key; the next day, or a regenerated link: another.
        assert_eq!(
            maintenance_key(&link, now + chrono::Duration::hours(11)),
            key
        );
        assert_ne!(
            maintenance_key(&link, now + chrono::Duration::hours(12)),
            key
        );
        let mut regenerated = link.clone();
        regenerated.rotated_at = now;
        assert_ne!(maintenance_key(&regenerated, now), key);

        // Kept under Node's namespace, where every process reads it.
        let value = CachedCalendarBody {
            body: "BEGIN:VCALENDAR".to_string(),
            etag: "\"e\"".to_string(),
            last_modified: now,
            truncated: false,
        };
        let backend = Arc::new(ou_cache::LocalCacheBackend::new(16));
        let cache = CalendarFeedCache::shared(backend.clone());
        assert!(cache.keep_maintenance_body(&key, &value).await);
        assert_eq!(cache.maintenance_body(&key).await, Some(value.clone()));
        assert!(backend
            .get(&format!("maintenance-calendar-{key}"))
            .await
            .ok()
            .flatten()
            .is_some());
        // Too large to keep: served, not kept.
        let large = CachedCalendarBody {
            body: "x".repeat(MAX_CACHED_MAINTENANCE_CALENDAR_BYTES + 1),
            ..value.clone()
        };
        assert!(!cache.keep_maintenance_body("team:large", &large).await);

        // One render of a key at a time: the next request waits for it.
        let RenderClaim::Mine(mine) = cache.claim_maintenance(&key) else {
            return Err("nobody was rendering it".to_string());
        };
        let RenderClaim::Theirs(waiting) = cache.claim_maintenance(&key) else {
            return Err("it is being rendered".to_string());
        };
        mine.finish(Some(&value));
        assert_eq!(CalendarFeedCache::joined(waiting).await, Some(value));
        Ok(())
    }

    #[tokio::test]
    async fn bodies_are_kept_in_the_shared_cache_and_in_this_process_without_it() {
        let value = CachedCalendarBody {
            body: "BEGIN:VCALENDAR".to_string(),
            etag: "\"e\"".to_string(),
            last_modified: DateTime::<Utc>::MIN_UTC,
            truncated: true,
        };
        let backend = Arc::new(ou_cache::LocalCacheBackend::new(16));
        let shared = CalendarFeedCache::shared(backend.clone());
        assert!(shared.is_shared());
        assert!(shared.keep_body("body:k", &value).await);
        assert!(shared.keep_last_good("lastgood:k", &value).await);
        // Under Node's namespace, where another process reads it.
        let other = CalendarFeedCache::shared(backend.clone());
        assert_eq!(other.body("body:k").await, Some(value.clone()));
        assert_eq!(other.last_good("lastgood:k").await, Some(value.clone()));
        assert!(backend
            .get("oncall-calendar-body:k")
            .await
            .ok()
            .flatten()
            .is_some());
        // Not kept in this process as well.
        shared.clear_in_process_state();
        assert_eq!(shared.body("body:k").await, Some(value.clone()));

        let alone = CalendarFeedCache::in_process();
        assert!(!alone.is_shared());
        assert!(alone.keep_body("body:k", &value).await);
        assert_eq!(alone.body("body:k").await, Some(value.clone()));
        alone.clear_in_process_state();
        assert_eq!(alone.body("body:k").await, None);

        // Too large to keep: served, not kept.
        let large = CachedCalendarBody {
            body: "x".repeat(MAX_CACHED_BODY_BYTES + 1),
            ..value.clone()
        };
        assert!(!alone.keep_body("body:large", &large).await);
        assert_eq!(alone.body("body:large").await, None);
        assert!(alone.keep_last_good("lastgood:large", &large).await);

        // Something that is no body is a miss.
        assert!(backend
            .set(
                "oncall-calendar-body:foreign",
                "not json".to_string(),
                Duration::from_secs(60),
            )
            .await
            .is_ok());
        assert_eq!(shared.body("body:foreign").await, None);
    }

    /// A Valkey that answers nothing.
    struct Unreachable;

    #[async_trait::async_trait]
    impl CacheBackend for Unreachable {
        async fn get(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("down".to_string()))
        }
        async fn set(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("down".to_string()))
        }
        async fn delete(&self, _key: &str) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("down".to_string()))
        }
    }

    #[tokio::test]
    async fn while_valkey_is_down_bodies_are_kept_in_this_process() {
        let value = CachedCalendarBody {
            body: "BEGIN:VCALENDAR".to_string(),
            etag: "\"e\"".to_string(),
            last_modified: DateTime::<Utc>::MIN_UTC,
            truncated: false,
        };
        let cache = CalendarFeedCache::shared(Arc::new(Unreachable));
        assert!(cache.keep_body("body:k", &value).await);
        assert!(cache.keep_last_good("lastgood:k", &value).await);
        assert_eq!(cache.body("body:k").await, Some(value.clone()));
        assert_eq!(cache.last_good("lastgood:k").await, Some(value));
        cache.clear_in_process_state();
        assert_eq!(cache.body("body:k").await, None);
        assert_eq!(cache.last_good("lastgood:k").await, None);
    }
}
