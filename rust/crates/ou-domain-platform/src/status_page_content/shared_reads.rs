//! What a status page shows, read once for all who open it within some seconds (Node's
//! `StatusPageOverviewCache`).
//!
//! A page is opened by everybody at the same moment: when something is down. What it shows is the
//! same for each of them, so the overview is read and written out once, kept for [`SHOWN_FOR`]
//! from the start of the read, and handed to all who ask meanwhile; the summary and the badge are
//! made of the same read. Whether a reader may see the page is asked before, on every request:
//! nothing of that is kept here.
//!
//! What is kept belongs to the generation its project had when the read started
//! ([`StatusPageGenerations`]). A write that can take something off a page
//! ([`super::hiding_writes`]) starts a new one, so that the next reader, of this process or
//! another, gets the page read anew.

use super::handlers::{badge_of_overview, build_status_page_summary_from_overview};
use super::helpers::EncodedJson;
use super::overview::{read_overview, UptimeInputs};
use crate::state::PlatformDomainState;
use crate::status_page_uptime::resolve_timezone;
use crate::PlatformError;
use moka::future::Cache;
use moka::Expiry;
use ou_cache::{CacheBackend, PubSubBackend};
use ou_telemetry::cache_generations::CacheGenerations;
use ou_telemetry::ttl_cache::SystemClock;
use std::fmt;
use std::future::Future;
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long what was read of a page is shown (Node's `TTL_MS`).
const SHOWN_FOR: Duration = Duration::from_secs(15);

/// How much is kept of the overviews, and as much again of the answers made of them, in bytes.
const KEPT_BYTES: u64 = 64 * 1024 * 1024;

/// Where Node keeps the generations of a project's status pages in Valkey
/// (`STATUS_PAGE_OVERVIEW_CACHE_NAMESPACE`), and for how long.
const GENERATIONS_NAMESPACE: &str = "status-page-overview";
const GENERATIONS_KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// The key of the generation all projects share.
const EVERY_PROJECT: &str = "generation-*";

/// The generation the status pages of each project are in: a new one starts with every write that
/// can take something off a page, and every process learns of it.
#[derive(Debug)]
pub struct StatusPageGenerations(CacheGenerations);

impl StatusPageGenerations {
    /// The generations kept in `cache`, a new one announced on `pubsub`.
    pub fn new(cache: Arc<dyn CacheBackend>, pubsub: Option<Arc<dyn PubSubBackend>>) -> Self {
        Self(CacheGenerations::new(
            GENERATIONS_NAMESPACE,
            "the status pages' overviews",
            GENERATIONS_KEPT_FOR,
            Some(cache),
            pubsub,
            Arc::new(SystemClock),
        ))
    }

    /// Node's key of a project's generation.
    fn key_of(project_id: &str) -> String {
        format!("generation-{}", project_id.to_ascii_lowercase())
    }

    /// The generation the status pages of `project_id` are in.
    pub(super) async fn of(&self, project_id: &str) -> String {
        let project = Self::key_of(project_id);
        let (every, own) = tokio::join!(self.0.get(EVERY_PROJECT), self.0.get(&project));
        format!("{every}/{own}")
    }

    /// Starts a new generation of the status pages of `project_ids`, or of every project where
    /// none are named.
    pub(super) async fn start_new(&self, project_ids: &[String]) {
        let mut keys: Vec<String> = project_ids.iter().map(|id| Self::key_of(id)).collect();
        if keys.is_empty() {
            keys.push(EVERY_PROJECT.to_string());
        }
        self.0.bump(&keys).await;
    }
}

/// Something made of one read of a page, shown until the read is [`SHOWN_FOR`] old.
trait OfOneRead {
    fn shown_until(&self) -> Instant;
    fn bytes(&self) -> usize;
}

/// What a page's overview, summary and badge are made of: the same for every reader.
pub(super) struct SharedOverview {
    /// This read's own, by which the answers made of it are kept.
    id: Uuid,
    shown_until: Instant,
    /// The overview's JSON but for the history of its uptime, which depends on the reader's time
    /// zone, and the rows of its timeline, and without the brace that ends it.
    opening: String,
    uptime: UptimeInputs,
    pub(super) summary: EncodedJson,
    /// The name and color of the status on the page's badge.
    pub(super) badge: (String, String),
}

/// The overview as readers in one time zone get it, with the rows of its timeline or without.
pub(super) struct SharedAnswer {
    shown_until: Instant,
    pub(super) json: EncodedJson,
}

impl OfOneRead for SharedOverview {
    fn shown_until(&self) -> Instant {
        self.shown_until
    }

    fn bytes(&self) -> usize {
        self.opening.len() + self.summary.len()
    }
}

impl OfOneRead for SharedAnswer {
    fn shown_until(&self) -> Instant {
        self.shown_until
    }

    fn bytes(&self) -> usize {
        self.json.len()
    }
}

impl SharedOverview {
    async fn read(state: &PlatformDomainState, page_id: Uuid) -> Result<Self, PlatformError> {
        let shown_until = Instant::now() + SHOWN_FOR;
        let (overview, uptime) = read_overview(state, page_id).await?;
        let mut opening = overview.to_string();
        opening.pop();
        Ok(Self {
            id: Uuid::new_v4(),
            shown_until,
            opening,
            uptime,
            summary: EncodedJson::of(&build_status_page_summary_from_overview(&overview)),
            badge: badge_of_overview(&overview),
        })
    }

    async fn answer(
        &self,
        state: &PlatformDomainState,
        timezone: &str,
        with_timeline_rows: bool,
    ) -> Result<SharedAnswer, PlatformError> {
        let history = self.uptime.history(state, timezone).await?;
        let mut parts = vec![
            (
                "monitorGroupMergedDowntime",
                history.monitor_group_merged_downtime,
            ),
            ("uptimeDailyAggregate", history.uptime_daily_aggregate),
            (
                "monitorGroupUptimeDailyAggregate",
                history.monitor_group_uptime_daily_aggregate,
            ),
        ];
        if with_timeline_rows {
            let rows = self.uptime.timeline_rows(state).await?;
            parts.push(("monitorStatusTimelines", rows));
        }
        let mut json = self.opening.clone();
        for (name, part) in parts {
            json.push_str(",\"");
            json.push_str(name);
            json.push_str("\":");
            json.push_str(&part.to_string());
        }
        json.push('}');
        Ok(SharedAnswer {
            shown_until: self.shown_until,
            json: EncodedJson::written(json),
        })
    }
}

struct UntilTheReadIsOld;

impl<K, V: OfOneRead> Expiry<K, Arc<V>> for UntilTheReadIsOld {
    fn expire_after_create(&self, _: &K, value: &Arc<V>, created_at: Instant) -> Option<Duration> {
        Some(value.shown_until().saturating_duration_since(created_at))
    }
}

fn reads_kept<K, V>() -> Cache<K, Arc<V>>
where
    K: Hash + Eq + Send + Sync + 'static,
    V: OfOneRead + Send + Sync + 'static,
{
    Cache::builder()
        .max_capacity(KEPT_BYTES)
        .weigher(|_: &K, value: &Arc<V>| u32::try_from(value.bytes()).unwrap_or(u32::MAX))
        .expire_after(UntilTheReadIsOld)
        .build()
}

/// What `cache` keeps under `key`, else what `read` finds, read once for all who ask meanwhile.
/// The read goes on when the reader it was started for goes away. One that fails is not kept.
async fn kept_or_read<K, V>(
    cache: &Cache<K, Arc<V>>,
    key: K,
    read: impl Future<Output = Result<V, PlatformError>> + Send + 'static,
) -> Result<Arc<V>, PlatformError>
where
    K: Hash + Eq + Send + Sync + 'static,
    V: Send + Sync + 'static,
{
    if let Some(kept) = cache.get(&key).await {
        return Ok(kept);
    }
    let cache = cache.clone();
    let read = tokio::spawn(async move {
        let read = async move { read.await.map(Arc::new) };
        cache.try_get_with(key, read).await
    });
    match read.await {
        Ok(read) => read.map_err(Arc::unwrap_or_clone),
        Err(stopped) => Err(PlatformError::Internal(format!(
            "Reading the status page stopped: {stopped}"
        ))),
    }
}

/// What this process keeps of the status pages it reads.
pub struct StatusPageReads {
    generations: Arc<StatusPageGenerations>,
    /// By page and generation.
    overviews: Cache<(Uuid, String), Arc<SharedOverview>>,
    /// By overview, time zone and whether the rows of the timeline are in it.
    answers: Cache<(Uuid, String, bool), Arc<SharedAnswer>>,
}

impl fmt::Debug for StatusPageReads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusPageReads")
            .field("overviews", &self.overviews.entry_count())
            .field("answers", &self.answers.entry_count())
            .finish_non_exhaustive()
    }
}

impl StatusPageReads {
    /// Reads kept as long as `generations` says nothing left the page.
    pub fn new(generations: Arc<StatusPageGenerations>) -> Self {
        Self {
            generations,
            overviews: reads_kept(),
            answers: reads_kept(),
        }
    }
}

/// What the page `page_id` of `project_id` shows, whoever asks: ask only once the reader may see
/// it.
pub(super) async fn shared_overview(
    state: &Arc<PlatformDomainState>,
    page_id: Uuid,
    project_id: &str,
) -> Result<Arc<SharedOverview>, PlatformError> {
    let Some(reads) = &state.status_page_reads else {
        return SharedOverview::read(state, page_id).await.map(Arc::new);
    };
    let generation = reads.generations.of(project_id).await;
    let state = Arc::clone(state);
    let read = async move { SharedOverview::read(&state, page_id).await };
    kept_or_read(&reads.overviews, (page_id, generation), read).await
}

/// `overview` with its uptime history cut into days, and with the rows of its timeline if asked
/// for: read only then. The days are those of `timezone`, or of the time zone of the page's service
/// hours: a day it is closed on is one day for every reader.
pub(super) async fn shared_answer(
    state: &Arc<PlatformDomainState>,
    overview: Arc<SharedOverview>,
    timezone: Option<&str>,
    with_timeline_rows: bool,
) -> Result<Arc<SharedAnswer>, PlatformError> {
    let of_service_hours = overview.uptime.service_hours_timezone();
    let (_, timezone) = resolve_timezone(of_service_hours.or(timezone));
    let Some(reads) = &state.status_page_reads else {
        let answer = overview.answer(state, &timezone, with_timeline_rows).await;
        return answer.map(Arc::new);
    };
    let key = (overview.id, timezone.clone(), with_timeline_rows);
    let state = Arc::clone(state);
    let read = async move { overview.answer(&state, &timezone, with_timeline_rows).await };
    kept_or_read(&reads.answers, key, read).await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Read(Instant);

    impl OfOneRead for Read {
        fn shown_until(&self) -> Instant {
            self.0
        }

        fn bytes(&self) -> usize {
            0
        }
    }

    /// The seconds count from the start of a read, so nobody is shown what is older than they are.
    #[test]
    fn what_was_read_is_kept_until_its_read_is_fifteen_seconds_old() {
        let started = Instant::now();
        let read = Arc::new(Read(started + SHOWN_FOR));
        for (took, is_kept_for) in [(0, 15), (4, 11), (15, 0), (60, 0)] {
            let is_there_at = started + Duration::from_secs(took);
            assert_eq!(
                UntilTheReadIsOld.expire_after_create(&(), &read, is_there_at),
                Some(Duration::from_secs(is_kept_for)),
                "a read of {took} seconds"
            );
        }
    }
}
