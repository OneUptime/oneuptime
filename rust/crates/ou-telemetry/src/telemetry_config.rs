//! What ingest reads of a project's telemetry configuration, and how long it
//! goes by what it read, as Node's ingest goes by it:
//!
//! - [`TelemetryConfigVersions`] (`Common/Server/Utils/Telemetry/TelemetryConfigVersions.ts`):
//!   whether a kind of configuration changed, on any server, Node's or Rust's.
//!   Each kind has a generation (`<kind>`) and a generation for every project
//!   (`<kind>:*`), and each project a version of each kind, all in Valkey under
//!   Node's keys (#12534). Every write of the tables a kind is read from
//!   ([`TelemetryConfigKind::tables`]) moves them once it is committed
//!   ([`announce_writes`]), so the next batch goes by it. So does deleting or
//!   renaming a service or another resource that telemetry is filed under.
//! - [`ProjectSet`] and [`ConfiguredProjects`] (`ProjectSet.ts`,
//!   `ConfiguredProjects.ts`): which projects have an enabled row of a kind, so
//!   a project with none is never read (#12281).
//! - [`PipelineCache`] (`PipelineCache.ts`): a project's configuration of a
//!   kind, kept until a write says it changed (at most ten minutes), or a
//!   minute while that cannot be known. Loads that overlap share one read, and
//!   a read that fails answers what the last one found (#12532).
//! - [`FailedLoads`] (`ProjectConfigLoad.ts`): a batch whose project's
//!   configuration cannot be read goes without it, or is held back for it,
//!   and says so once a minute (#12281, #12550).

use crate::cache_generations::{
    is_shared_generation, last_said, new_generation_token, CacheGenerations, DEFAULT_GENERATION,
};
use crate::service_resolution::{finds_rows_by, named_tables, SERVICE_TABLE};
use crate::ttl_cache::{CacheClock, TtlCache};
use async_trait::async_trait;
use futures::future::{BoxFuture, FutureExt, Shared};
use ou_cache::{CacheBackend, PubSubBackend};
use ou_db_pg::written_rows::{RowsWritten, WrittenRowsListener};
use ou_db_pg::{HookRegistryError, PgHookRegistry};
use ou_runtime::requests::spawn;
use parking_lot::Mutex;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The namespace of the kinds' generations (`telemetry-config-generation`).
pub const GENERATION_NAMESPACE: &str = "telemetry-config-generation";
/// The namespace of the projects' versions (`PROJECT_VERSION_NAMESPACE`).
pub const PROJECT_VERSION_NAMESPACE: &str = "telemetry-config-version";
/// How long a generation or a project's version is kept (`GENERATION_TTL_SECONDS`).
pub const GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// What a project's version reads as before any write changed it (`DEFAULT_PROJECT_VERSION`).
pub const DEFAULT_PROJECT_VERSION: &str = "0";
/// How long what was read under a version is kept while nothing says it
/// changed (`CONFIG_KEPT_WHILE_UNCHANGED_MS`).
pub const CONFIG_KEPT_WHILE_UNCHANGED: Duration = Duration::from_secs(10 * 60);
/// How long which projects have a kind is kept while its version cannot be
/// read (`CONFIGURED_PROJECTS_TTL_MS`).
pub const CONFIGURED_PROJECTS_TTL: Duration = Duration::from_secs(55);
/// How long past its time which projects have a kind is answered while it is
/// read again (`CONFIGURED_PROJECTS_MAX_STALE_MS`).
pub const CONFIGURED_PROJECTS_MAX_STALE: Duration = Duration::from_secs(5);
/// How long a failed read of which projects have a kind stands
/// (`CONFIGURED_PROJECTS_FAILED_READ_TTL_MS`).
pub const CONFIGURED_PROJECTS_FAILED_READ_TTL: Duration = Duration::from_secs(10);
/// How long a project's configuration is kept while its kind's version cannot
/// be read: a minute, every kind's (`CACHE_TTL_MS`).
pub const CONFIG_CACHE_TTL: Duration = Duration::from_secs(60);
/// At most how many projects' configuration of a kind is kept (`MAX_CACHED_PROJECTS`).
pub const MAX_CACHED_PROJECTS: usize = 10_000;
/// How long what was read last is answered after a read again failed, before
/// it is tried again (`FAILED_READ_RETRY_MS`).
pub const FAILED_READ_RETRY: Duration = Duration::from_secs(10);
/// How often a cache says it could not read (`FAILED_READ_LOG_INTERVAL_MS`).
pub const FAILED_READ_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// How often, at most, a surface says its batches went without a kind of
/// their project's configuration, or were held back for it
/// (`FAILED_LOAD_LOG_INTERVAL_MS`).
pub const FAILED_LOAD_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// A kind of telemetry configuration ingest reads (`TelemetryConfigKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryConfigKind {
    /// Log pipelines and their processors.
    LogPipelines,
    /// Log drop filters.
    LogDropFilters,
    /// Log scrub rules.
    LogScrubRules,
    /// Trace pipelines and their processors.
    TracePipelines,
    /// Trace drop filters.
    TraceDropFilters,
    /// Trace scrub rules.
    TraceScrubRules,
    /// Metric pipeline rules.
    MetricPipelineRules,
    /// A project's own LLM model prices.
    LlmModelPrices,
}

/// Columns that ingest keeps counting and never reads: a drop filter's count of what it dropped,
/// and when it last did. A write of these alone changes no configuration
/// (`COLUMNS_INGEST_NEVER_READS`).
const COLUMNS_INGEST_NEVER_READS: [&str; 2] = ["droppedCount", "lastDroppedAt"];

impl TelemetryConfigKind {
    /// Every kind.
    pub const ALL: [Self; 8] = [
        Self::LogPipelines,
        Self::LogDropFilters,
        Self::LogScrubRules,
        Self::TracePipelines,
        Self::TraceDropFilters,
        Self::TraceScrubRules,
        Self::MetricPipelineRules,
        Self::LlmModelPrices,
    ];

    /// The tables ingest reads the kind from (`TELEMETRY_CONFIG_TABLES`): the one that holds it,
    /// and the one of a pipeline's processors, which are read with it. Every read of a project's
    /// configuration takes its tables from here, as every write of them is announced from here.
    pub const fn tables(self) -> &'static [&'static str] {
        match self {
            Self::LogPipelines => &["LogPipeline", "LogPipelineProcessor"],
            Self::LogDropFilters => &["LogDropFilter"],
            Self::LogScrubRules => &["LogScrubRule"],
            Self::TracePipelines => &["TracePipeline", "TracePipelineProcessor"],
            Self::TraceDropFilters => &["TraceDropFilter"],
            Self::TraceScrubRules => &["TraceScrubRule"],
            Self::MetricPipelineRules => &["MetricPipelineRule"],
            Self::LlmModelPrices => &["LlmModelPrice"],
        }
    }

    /// The table that holds the kind.
    pub const fn table(self) -> &'static str {
        self.tables()[0]
    }

    /// The kind the rows of `table_name` belong to, if ingest reads any from it
    /// (`TelemetryConfigVersions.getKindOfTable`).
    pub fn of_table(table_name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.tables().contains(&table_name))
    }

    /// The kind's name in its Valkey keys.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::LogPipelines => "log-pipelines",
            Self::LogDropFilters => "log-drop-filters",
            Self::LogScrubRules => "log-scrub-rules",
            Self::TracePipelines => "trace-pipelines",
            Self::TraceDropFilters => "trace-drop-filters",
            Self::TraceScrubRules => "trace-scrub-rules",
            Self::MetricPipelineRules => "metric-pipeline-rules",
            Self::LlmModelPrices => "llm-model-prices",
        }
    }

    /// What its rows are, for the log: "log scrub rules".
    pub const fn what(self) -> &'static str {
        match self {
            Self::LogPipelines => "log pipelines",
            Self::LogDropFilters => "log drop filters",
            Self::LogScrubRules => "log scrub rules",
            Self::TracePipelines => "trace pipelines",
            Self::TraceDropFilters => "trace drop filters",
            Self::TraceScrubRules => "trace scrub rules",
            Self::MetricPipelineRules => "metric pipeline rules",
            Self::LlmModelPrices => "LLM model prices",
        }
    }
}

/// A read of configuration that failed: why, for the log alone.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigReadError {
    /// It cannot be read now.
    #[error("{0}")]
    Unreadable(String),
    /// It is more than is read, until somebody makes it less.
    #[error("{0}")]
    TooLarge(String),
}

impl From<sqlx::Error> for ConfigReadError {
    fn from(err: sqlx::Error) -> Self {
        Self::Unreadable(err.to_string())
    }
}

/// A kind's version now: its generation and its every-project generation
/// (`TelemetryConfigVersion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigVersion {
    /// The kind's generation: starts anew when any project's rows of it change.
    pub kind_generation: String,
    /// The kind's every-project generation: starts anew when rows of it
    /// change whose projects are not known.
    pub every_project_generation: String,
}

/// The versions of the projects' telemetry configuration, kept in Valkey
/// where Node keeps them (`TelemetryConfigVersions`).
pub struct TelemetryConfigVersions {
    generations: Arc<CacheGenerations>,
    cache: Option<Arc<dyn CacheBackend>>,
    resend_after: Vec<Duration>,
    // The resend each key waits for, by the order it was scheduled in.
    resends: Arc<Mutex<HashMap<String, u64>>>,
    resends_scheduled: AtomicU64,
}

impl fmt::Debug for TelemetryConfigVersions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelemetryConfigVersions")
            .field("generations", &self.generations)
            .finish_non_exhaustive()
    }
}

impl TelemetryConfigVersions {
    /// The versions kept in `cache`, changes announced on `pubsub`. Without a
    /// cache no version can be read, as Node's cannot without Valkey.
    pub fn new(
        cache: Option<Arc<dyn CacheBackend>>,
        pubsub: Option<Arc<dyn PubSubBackend>>,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            generations: Arc::new(CacheGenerations::new(
                GENERATION_NAMESPACE,
                "projects' telemetry configuration",
                GENERATION_TTL,
                cache.clone(),
                pubsub,
                clock,
            )),
            cache,
            resend_after: RESEND_AFTER.to_vec(),
            resends: Arc::new(Mutex::new(HashMap::new())),
            resends_scheduled: AtomicU64::new(0),
        }
    }

    /// The same, a change Valkey did not take told it again after each of
    /// `resend_after` rather than [`RESEND_AFTER`]: for tests.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_resend_after(mut self, resend_after: Vec<Duration>) -> Self {
        // Told again at least once, as Node does.
        if !resend_after.is_empty() {
            self.resend_after = resend_after;
        }
        self
    }

    /// `kind`'s version now, or `None` while Valkey is not configured or cannot say it
    /// (`TelemetryConfigVersions.getVersion`).
    pub async fn version(&self, kind: TelemetryConfigKind) -> Option<ConfigVersion> {
        self.cache.as_ref()?;
        let kind_generation = self.generations.get(kind.slug()).await;
        let every_project_generation = self.generations.get(&every_project_key(kind)).await;
        (is_shared_generation(&kind_generation) && is_shared_generation(&every_project_generation))
            .then_some(ConfigVersion {
                kind_generation,
                every_project_generation,
            })
    }

    /// `project_id`'s version of `kind`, or `None` while Valkey cannot say it
    /// (`TelemetryConfigVersions.getProjectVersion`).
    pub async fn project_version(
        &self,
        kind: TelemetryConfigKind,
        project_id: &str,
    ) -> Option<String> {
        let read = match &self.cache {
            Some(cache) => cache.get(&project_version_key(kind, project_id)).await,
            None => return None,
        };
        match read {
            Ok(version) => Some(
                version
                    .filter(|version| !version.is_empty())
                    .unwrap_or_else(|| DEFAULT_PROJECT_VERSION.to_string()),
            ),
            Err(err) => {
                tracing::debug!(error = %err, "a project's telemetry configuration version could not be read");
                None
            }
        }
    }

    /// Says `kind` changed in `project_ids` (`TelemetryConfigVersions.changed`):
    /// each project's version starts anew, then the kind's generation, so
    /// every process reads those projects again, and only those. With no
    /// project, or when Valkey does not take the projects' versions, every
    /// project's is read again. Never fails: a change that cannot be told is
    /// seen when what was kept runs out.
    pub async fn changed(&self, kind: TelemetryConfigKind, project_ids: &[String]) {
        let mut keys: Vec<String> = Vec::new();
        for project_id in project_ids {
            let project_id = project_id.trim().to_lowercase();
            if !project_id.is_empty() && !keys.contains(&project_id) {
                keys.push(project_id);
            }
        }
        if keys.is_empty() {
            self.changed_for_every_project(kind).await;
            return;
        }
        let Some(cache) = &self.cache else {
            // Single-node install without Valkey (#21812): bump locally with no Valkey warning.
            self.changed_for_every_project(kind).await;
            return;
        };
        let version = new_generation_token();
        let mut written = Ok(());
        for project_id in &keys {
            let key = project_version_key(kind, project_id);
            if let Err(err) = cache.set(&key, version.clone(), GENERATION_TTL).await {
                written = Err(err.to_string());
                break;
            }
        }
        if let Err(err) = written {
            let slug = kind.slug();
            let message = format!(
                "Telemetry configuration: Valkey did not take which projects' {slug} changed, so every project's {slug} is read again: {err}"
            );
            tracing::warn!("{message}");
            self.changed_for_every_project(kind).await;
            return;
        }
        self.bump(kind.slug().to_string()).await;
    }

    /// Says `kind` changed in projects not known
    /// (`TelemetryConfigVersions.changedForEveryProject`): every project's
    /// is read again.
    pub async fn changed_for_every_project(&self, kind: TelemetryConfigKind) {
        self.bump(every_project_key(kind)).await;
    }

    /// Which generation of the names of `table`'s rows in `project_id` this is, for what is
    /// remembered of the service or other resource a name stands for: another one begins when a
    /// row is deleted or gets another name, on any server. Empty before the first; the last one
    /// known while Valkey does not answer.
    pub async fn names_generation(&self, table: &str, project_id: &str) -> String {
        let unchanged = format!("{DEFAULT_GENERATION}.{DEFAULT_GENERATION}");
        let mut generations = Vec::new();
        for key in [
            names_key(table, project_id),
            names_key(table, EVERY_PROJECT),
        ] {
            let generation = self.generations.get(&key).await;
            let generation = last_said(&generation);
            if generation != unchanged {
                generations.push(generation.to_string());
            }
        }
        generations.join("/")
    }

    /// Says that rows of `table` in `project_ids` were deleted or got another name: in every
    /// project, when it is not known in which.
    async fn names_changed(&self, table: &str, project_ids: &[String]) {
        if project_ids.is_empty() {
            self.bump(names_key(table, EVERY_PROJECT)).await;
        }
        for project_id in project_ids {
            self.bump(names_key(table, project_id)).await;
        }
    }

    /// Whether a change Valkey did not take still waits to be told it again.
    #[cfg(any(test, feature = "testkit"))]
    pub fn has_pending_resend(&self) -> bool {
        !self.resends.lock().is_empty()
    }

    /// Starts a new generation of `key`; one Valkey did not take is told it
    /// again a while after, and again, until it takes it
    /// (`TelemetryConfigVersions.bump`).
    async fn bump(&self, key: String) {
        self.generations.bump(std::slice::from_ref(&key)).await;
        if !self.generations.has_unsent_change(&key) {
            self.resends.lock().remove(&key);
            return;
        }
        // Told again from a task of its own: without a runtime, when read next.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let order = self.resends_scheduled.fetch_add(1, Ordering::SeqCst);
        self.resends.lock().insert(key.clone(), order);
        let generations = Arc::clone(&self.generations);
        let resends = Arc::clone(&self.resends);
        let resend_after = self.resend_after.clone();
        ou_runtime::requests::spawn_on(&runtime, async move {
            let attempts = resend_after.len();
            for (attempt, delay) in resend_after.into_iter().enumerate() {
                tokio::time::sleep(delay).await;
                // Reading a generation writes a change Valkey did not take.
                generations.get(&key).await;
                let mut resends = resends.lock();
                if resends.get(&key) != Some(&order) {
                    // Taken since, or a newer change is told in its place.
                    return;
                }
                if attempt + 1 == attempts || !generations.has_unsent_change(&key) {
                    resends.remove(&key);
                    return;
                }
            }
        });
    }
}

/// A committed write of a table ingest reads configuration from: the projects of its rows have
/// changed, or every project where the write does not say whose they are
/// (`TelemetryConfigVersions.afterCreate`, `afterUpdate`, `afterDelete`, `afterWriteWithoutHooks`).
#[async_trait]
impl WrittenRowsListener for TelemetryConfigVersions {
    async fn rows_written(&self, written: RowsWritten<'_>) {
        let writes_all = written.columns.is_empty();
        let table = written.table_name;
        let mut columns = written.columns.iter();
        let is_renamed = columns.any(|column| finds_rows_by(table, column));
        if is_renamed || (written.are_deleted && named_tables().any(|named| named == table)) {
            self.names_changed(table, &written.project_ids).await;
        }
        if table == SERVICE_TABLE {
            // A scrub rule for one service goes by the name of the service's telemetry too, and
            // passes from a service that was deleted to the one that has that name next (#20395).
            if writes_all || is_renamed {
                for kind in [
                    TelemetryConfigKind::LogScrubRules,
                    TelemetryConfigKind::TraceScrubRules,
                ] {
                    self.changed(kind, &written.project_ids).await;
                }
            }
            return;
        }
        let Some(kind) = TelemetryConfigKind::of_table(table) else {
            return;
        };
        let is_only_counted = !writes_all
            && (written.columns.iter()).all(|column| COLUMNS_INGEST_NEVER_READS.contains(column));
        if !is_only_counted {
            self.changed(kind, &written.project_ids).await;
        }
    }
}

/// Has `versions` told of every write of the tables ingest reads configuration from, and of the
/// services and other resources telemetry is filed under, by any service `registry` is handed to.
pub fn announce_writes(
    registry: &mut PgHookRegistry,
    versions: &Arc<TelemetryConfigVersions>,
) -> Result<(), HookRegistryError> {
    let tables = TelemetryConfigKind::ALL
        .iter()
        .flat_map(|kind| kind.tables().iter().copied());
    for table in tables.chain(named_tables()) {
        let listener = Arc::clone(versions) as Arc<dyn WrittenRowsListener>;
        registry.tell_of_writes(table, listener)?;
    }
    Ok(())
}

/// How long after a change Valkey did not take it is told again, each time
/// it still did not (`RESEND_AFTER_MS`).
pub const RESEND_AFTER: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
];

/// What stands for every project in the key of a generation.
const EVERY_PROJECT: &str = "*";

/// The key of the generation of the names of `table`'s rows in `project_id`.
fn names_key(table: &str, project_id: &str) -> String {
    format!("names:{table}:{}", project_id.trim().to_lowercase())
}

/// The key of the generation of every project of `kind`.
fn every_project_key(kind: TelemetryConfigKind) -> String {
    format!("{}:{EVERY_PROJECT}", kind.slug())
}

/// The Valkey key of `project_id`'s version of `kind`.
fn project_version_key(kind: TelemetryConfigKind, project_id: &str) -> String {
    format!(
        "{PROJECT_VERSION_NAMESPACE}-{}:{}",
        kind.slug(),
        project_id.trim().to_lowercase()
    )
}

/// The projects a [`ProjectSet`] holds.
pub type ProjectIds = Arc<HashSet<String>>;

/// How a [`ProjectSet`] reads its projects.
pub type ProjectSetRead =
    Arc<dyn Fn() -> BoxFuture<'static, Result<HashSet<String>, ConfigReadError>> + Send + Sync>;

type SharedProjectIds = Shared<BoxFuture<'static, Option<ProjectIds>>>;

#[derive(Debug, Clone)]
struct CachedProjects {
    value: Option<ProjectIds>,
    expires_at: Instant,
    is_read: bool,
    version: Option<String>,
    read_at: Instant,
}

struct ProjectsLoad {
    id: u64,
    version: Option<String>,
    future: SharedProjectIds,
}

#[derive(Default)]
struct ProjectSetState {
    cached: Option<CachedProjects>,
    last_read: Option<ProjectIds>,
    load: Option<ProjectsLoad>,
    loads: u64,
}

struct ProjectSetInner {
    what: String,
    read: ProjectSetRead,
    ttl: Duration,
    failed_read_ttl: Duration,
    max_stale: Duration,
    versioned_ttl: Duration,
    clock: Arc<dyn CacheClock>,
    state: Mutex<ProjectSetState>,
}

/// A set of projects read now and then, as Node's `ProjectSet` keeps one:
/// under a version, while the version stands (at most `versioned_ttl`);
/// without one, `ttl` long and read again in the background for `max_stale`
/// past it. A read that fails answers the last read, or nothing, for
/// `failed_read_ttl`. Reads that overlap share one.
#[derive(Clone)]
pub struct ProjectSet {
    inner: Arc<ProjectSetInner>,
}

impl fmt::Debug for ProjectSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectSet")
            .field("what", &self.inner.what)
            .finish_non_exhaustive()
    }
}

/// How long a [`ProjectSet`] goes by what it read.
#[derive(Debug, Clone, Copy)]
pub struct ProjectSetTimes {
    /// How long a read stands without a version.
    pub ttl: Duration,
    /// How long a failed read stands.
    pub failed_read_ttl: Duration,
    /// How long past `ttl` a read is answered while it is read again.
    pub max_stale: Duration,
    /// How long a read under a version stands while the version does.
    pub versioned_ttl: Duration,
}

impl ProjectSet {
    /// The projects `read` reads, `what` naming them in the log.
    pub fn new(
        what: impl Into<String>,
        read: ProjectSetRead,
        times: ProjectSetTimes,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            inner: Arc::new(ProjectSetInner {
                what: what.into(),
                read,
                ttl: times.ttl,
                failed_read_ttl: times.failed_read_ttl,
                max_stale: times.max_stale,
                versioned_ttl: times.versioned_ttl,
                clock,
                state: Mutex::new(ProjectSetState::default()),
            }),
        }
    }

    /// The projects, as last read under `version` (or without one), or
    /// `None` when they were never read and cannot be now (`getIfRead`).
    pub async fn get_if_read(&self, version: Option<&str>) -> Option<ProjectIds> {
        let load = match version {
            Some(version) => match self.read_under(version) {
                Ok(value) => return value,
                Err(load) => load,
            },
            None => match self.read_unversioned() {
                Ok(value) => return value,
                Err(load) => load,
            },
        };
        load.await
    }

    /// Forgets what was read, and any read under way (`forget`).
    pub fn forget(&self) {
        let mut state = self.inner.state.lock();
        state.cached = None;
        state.load = None;
    }

    fn read_under(&self, version: &str) -> Result<Option<ProjectIds>, SharedProjectIds> {
        let mut state = self.inner.state.lock();
        let now = self.inner.clock.now();
        if let Some(cached) = &state.cached {
            if !cached.is_read {
                if now < cached.expires_at {
                    return Ok(cached.value.clone());
                }
            } else if cached.version.as_deref() == Some(version)
                && now.saturating_duration_since(cached.read_at) < self.inner.versioned_ttl
            {
                return Ok(cached.value.clone());
            }
        }
        if let Some(load) = state
            .load
            .as_ref()
            .filter(|load| load.version.as_deref() == Some(version))
        {
            return Err(load.future.clone());
        }
        Err(self.start(&mut state, Some(version.to_string())))
    }

    fn read_unversioned(&self) -> Result<Option<ProjectIds>, SharedProjectIds> {
        let mut state = self.inner.state.lock();
        let Some(cached) = state.cached.clone() else {
            return Err(self.in_flight_or_start(&mut state));
        };
        let now = self.inner.clock.now();
        if now >= cached.expires_at {
            if now.saturating_duration_since(cached.expires_at) > self.inner.max_stale {
                return Err(self.in_flight_or_start(&mut state));
            }
            if state.load.is_none() {
                // Read again in the background; what was read is answered meanwhile.
                drop(self.start(&mut state, None));
            }
        }
        Ok(cached.value)
    }

    fn in_flight_or_start(&self, state: &mut ProjectSetState) -> SharedProjectIds {
        match &state.load {
            Some(load) => load.future.clone(),
            None => self.start(state, None),
        }
    }

    fn start(&self, state: &mut ProjectSetState, version: Option<String>) -> SharedProjectIds {
        state.loads += 1;
        let id = state.loads;
        let inner = Arc::clone(&self.inner);
        let read_version = version.clone();
        let future = async move {
            let read = (inner.read)().await;
            let mut state = inner.state.lock();
            let (value, is_read) = match read {
                Ok(projects) => (Some(Arc::new(projects)), true),
                Err(err) => {
                    log_failed_projects_read(&inner.what, &err, inner.clock.now());
                    (state.last_read.clone(), false)
                }
            };
            if state.load.as_ref().is_some_and(|load| load.id == id) {
                let read_at = inner.clock.now();
                state.load = None;
                state.cached = Some(CachedProjects {
                    value: value.clone(),
                    expires_at: read_at
                        + if is_read {
                            inner.ttl
                        } else {
                            inner.failed_read_ttl
                        },
                    is_read,
                    version: read_version,
                    read_at,
                });
                if is_read {
                    state.last_read.clone_from(&value);
                }
            }
            value
        }
        .boxed()
        .shared();
        state.load = Some(ProjectsLoad {
            id,
            version,
            future: future.clone(),
        });
        // To its end, also when whoever asked for it leaves: nobody else would move it on, and it
        // would keep its connection to PostgreSQL.
        spawn(future.clone());
        future
    }
}

/// When a read of which projects have configuration last said it failed, in
/// any set (`ConfiguredProjects.failedReadLastLoggedAt`).
static PROJECTS_FAILED_READ_LOGGED_AT: Mutex<Option<Instant>> = parking_lot::const_mutex(None);

/// Says a read of which projects have configuration failed: once a minute
/// at most, whichever set's it was (`ConfiguredProjects.logFailedRead`).
fn log_failed_projects_read(what: &str, err: &ConfigReadError, now: Instant) {
    {
        let mut logged_at = PROJECTS_FAILED_READ_LOGGED_AT.lock();
        if logged_at.is_some_and(|at| now.saturating_duration_since(at) < FAILED_READ_LOG_INTERVAL)
        {
            return;
        }
        *logged_at = Some(now);
    }
    let message = format!(
        "Telemetry ingest: could not read {what}; what was read last is used, or each project is read on its own until it can be"
    );
    tracing::warn!(error = %err, "{message}");
}

/// Which projects have an enabled row of a kind (`ConfiguredProjects`): a
/// project with none is not read at all.
pub struct ConfiguredProjects {
    kind: TelemetryConfigKind,
    versions: Arc<TelemetryConfigVersions>,
    projects: ProjectSet,
    was_version_unreadable: AtomicBool,
}

impl fmt::Debug for ConfiguredProjects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfiguredProjects")
            .field("kind", &self.kind)
            .field("projects", &self.projects)
            .finish_non_exhaustive()
    }
}

impl ConfiguredProjects {
    /// The projects with `kind`'s rows, as `read` reads them, kept as Node
    /// keeps them ([`CONFIGURED_PROJECTS_TTL`] and the rest).
    pub fn new(
        kind: TelemetryConfigKind,
        versions: Arc<TelemetryConfigVersions>,
        read: ProjectSetRead,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            kind,
            versions,
            projects: ProjectSet::new(
                format!("which projects have {}", kind.what()),
                read,
                ProjectSetTimes {
                    ttl: CONFIGURED_PROJECTS_TTL,
                    failed_read_ttl: CONFIGURED_PROJECTS_FAILED_READ_TTL,
                    max_stale: CONFIGURED_PROJECTS_MAX_STALE,
                    versioned_ttl: CONFIG_KEPT_WHILE_UNCHANGED,
                },
                clock,
            ),
            was_version_unreadable: AtomicBool::new(false),
        }
    }

    /// Whether `project_id` may have rows: unless it is known to have none (`mayHave`).
    pub async fn may_have(&self, project_id: &str) -> bool {
        self.has(project_id).await != Some(false)
    }

    /// Whether `project_id` has rows, or `None` when that cannot be known (`has`).
    pub async fn has(&self, project_id: &str) -> Option<bool> {
        let version = self.version().await;
        let projects = self.projects.get_if_read(version.as_deref()).await?;
        Some(projects.contains(&project_id.to_lowercase()))
    }

    async fn version(&self) -> Option<String> {
        let Some(version) = self.versions.version(self.kind).await else {
            self.was_version_unreadable.store(true, Ordering::SeqCst);
            return None;
        };
        if self.was_version_unreadable.swap(false, Ordering::SeqCst) {
            // What was read while no version could be told is not gone by under one.
            self.projects.forget();
        }
        Some(format!(
            "{}|{}",
            version.kind_generation, version.every_project_generation
        ))
    }
}

/// How a [`PipelineCache`] reads a project's configuration.
pub type ConfigLoad<T> = BoxFuture<'static, Result<T, ConfigReadError>>;

type SharedConfig<T> = Shared<BoxFuture<'static, Result<T, ConfigReadError>>>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadUnder {
    version: ConfigVersion,
    project_version: String,
}

#[derive(Debug, Clone)]
struct ConfigEntry<T> {
    value: T,
    read_under: Option<ReadUnder>,
    checked_at: Instant,
}

struct PendingConfig<T> {
    id: u64,
    order: u64,
    started_at: Instant,
    version: Option<ConfigVersion>,
    future: SharedConfig<T>,
}

#[derive(Debug, Clone)]
struct LastConfigRead<T> {
    value: T,
    read_at: Instant,
    order: u64,
}

struct ConfigCacheState<T> {
    cache: TtlCache<ConfigEntry<T>>,
    loading: HashMap<String, PendingConfig<T>>,
    loading_order: BTreeMap<u64, String>,
    last_read: HashMap<String, LastConfigRead<T>>,
    last_read_order: BTreeMap<u64, String>,
    failed_read_logged_at: Option<Instant>,
    failed_reads_not_logged: u64,
    version_unreadable_at: Option<Instant>,
    counter: u64,
}

impl<T> ConfigCacheState<T> {
    fn next(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn is_current(&self, key: &str, id: u64) -> bool {
        self.loading
            .get(key)
            .is_some_and(|pending| pending.id == id)
    }

    fn stop_loading(&mut self, key: &str) {
        if let Some(pending) = self.loading.remove(key) {
            self.loading_order.remove(&pending.order);
        }
    }

    fn forget_last_read(&mut self, key: &str) {
        if let Some(last) = self.last_read.remove(key) {
            self.last_read_order.remove(&last.order);
        }
    }
}

struct PipelineCacheInner<T> {
    max_entries: usize,
    ttl: Duration,
    what: &'static str,
    kind: TelemetryConfigKind,
    versions: Arc<TelemetryConfigVersions>,
    reads_only_its_kind: fn(&T) -> bool,
    bytes_of: fn(&T) -> usize,
    most_bytes: usize,
    clock: Arc<dyn CacheClock>,
    state: Mutex<ConfigCacheState<T>>,
}

/// Each project's configuration of a kind, as Node's `PipelineCache` keeps it.
pub struct PipelineCache<T> {
    inner: Arc<PipelineCacheInner<T>>,
}

impl<T> fmt::Debug for PipelineCache<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipelineCache")
            .field("what", &self.inner.what)
            .field("kind", &self.inner.kind)
            .finish_non_exhaustive()
    }
}

/// Every read of a kind depends on its rows alone.
pub fn reads_only_its_kind<T>(_value: &T) -> bool {
    true
}

impl<T: Clone + Send + Sync + 'static> PipelineCache<T> {
    /// A cache of at most `max_entries` projects' `kind`, kept `ttl` while
    /// its version cannot be read. What `reads_only_its_kind` says depends on
    /// more than the kind's rows is kept `ttl` long under a version too.
    pub fn new(
        what: &'static str,
        kind: TelemetryConfigKind,
        versions: Arc<TelemetryConfigVersions>,
        max_entries: usize,
        ttl: Duration,
        reads_only_its_kind: fn(&T) -> bool,
        clock: Arc<dyn CacheClock>,
    ) -> Self {
        Self {
            inner: Arc::new(PipelineCacheInner {
                max_entries,
                ttl,
                what,
                kind,
                versions,
                reads_only_its_kind,
                bytes_of: |_| 0,
                most_bytes: usize::MAX,
                clock,
                state: Mutex::new(ConfigCacheState {
                    cache: TtlCache::new(max_entries),
                    loading: HashMap::new(),
                    loading_order: BTreeMap::new(),
                    last_read: HashMap::new(),
                    last_read_order: BTreeMap::new(),
                    failed_read_logged_at: None,
                    failed_reads_not_logged: 0,
                    version_unreadable_at: None,
                    counter: 0,
                }),
            }),
        }
    }

    /// The same cache, still empty, that keeps `most_bytes` of all projects' at most, as
    /// `bytes_of` counts them.
    pub fn up_to(mut self, most_bytes: usize, bytes_of: fn(&T) -> usize) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.bytes_of = bytes_of;
            inner.most_bytes = most_bytes;
        }
        self
    }

    /// `key`'s configuration: what was kept, while it holds, else what
    /// `load` reads (`getOrLoad`).
    pub async fn get_or_load(
        &self,
        key: &str,
        load: impl FnOnce() -> ConfigLoad<T>,
    ) -> Result<T, ConfigReadError> {
        let version = self.version().await;
        let kept = {
            let mut state = self.inner.state.lock();
            state.cache.get(key, self.inner.clock.now())
        };
        if let Some(entry) = kept {
            if self.still_holds(key, &entry, version.as_ref()).await {
                return Ok(entry.value);
            }
        }
        let future = self.pending(key, version, load);
        future.await
    }

    /// Forgets `key`'s configuration, and what was read of it last (`forget`).
    pub fn forget(&self, key: &str) {
        let mut state = self.inner.state.lock();
        state.cache.delete(key);
        state.stop_loading(key);
        state.forget_last_read(key);
    }

    async fn version(&self) -> Option<ConfigVersion> {
        let version = self.inner.versions.version(self.inner.kind).await;
        if version.is_none() {
            self.inner.state.lock().version_unreadable_at = Some(self.inner.clock.now());
        }
        version
    }

    fn pending(
        &self,
        key: &str,
        version: Option<ConfigVersion>,
        load: impl FnOnce() -> ConfigLoad<T>,
    ) -> SharedConfig<T> {
        let inner = &self.inner;
        let mut state = inner.state.lock();
        let now = inner.clock.now();
        if let Some(existing) = state.loading.get(key) {
            if now.saturating_duration_since(existing.started_at) <= inner.ttl
                && existing.version == version
            {
                return existing.future.clone();
            }
        }
        state.stop_loading(key);
        let id = state.next();
        let future = Self::read(
            Arc::clone(inner),
            key.to_string(),
            id,
            version.clone(),
            now,
            load(),
        );
        if state.loading.len() >= inner.max_entries {
            // The oldest load past its time gives its slot up.
            let stalled = state
                .loading_order
                .first_key_value()
                .and_then(|(_, key)| state.loading.get(key).map(|pending| (key, pending)))
                .filter(|(_, pending)| {
                    now.saturating_duration_since(pending.started_at) > inner.ttl
                })
                .map(|(key, _)| key.clone());
            if let Some(stalled) = stalled {
                state.stop_loading(&stalled);
            }
        }
        if state.loading.len() < inner.max_entries {
            let order = state.next();
            state.loading_order.insert(order, key.to_string());
            state.loading.insert(
                key.to_string(),
                PendingConfig {
                    id,
                    order,
                    started_at: now,
                    version,
                    future: future.clone(),
                },
            );
            // To its end, as in `ProjectSet::start`.
            spawn(future.clone());
        }
        future
    }

    fn read(
        inner: Arc<PipelineCacheInner<T>>,
        key: String,
        id: u64,
        version: Option<ConfigVersion>,
        started_at: Instant,
        load: ConfigLoad<T>,
    ) -> SharedConfig<T> {
        async move {
            let read_under =
                match &version {
                    Some(version) => inner.versions.project_version(inner.kind, &key).await.map(
                        |project_version| ReadUnder {
                            version: version.clone(),
                            project_version,
                        },
                    ),
                    None => None,
                };
            let read = load.await;
            let mut state = inner.state.lock();
            let is_current = state.is_current(&key, id);
            let answer = match read {
                Ok(value) => {
                    if is_current {
                        let ttl = if read_under.is_some() && (inner.reads_only_its_kind)(&value) {
                            CONFIG_KEPT_WHILE_UNCHANGED
                        } else {
                            inner.ttl
                        };
                        let entry = ConfigEntry {
                            value: value.clone(),
                            read_under,
                            checked_at: started_at,
                        };
                        let now = inner.clock.now();
                        state.cache.set(&key, entry, ttl, now);
                        Self::remember(&inner, &mut state, &key, value.clone(), now);
                    }
                    Ok(value)
                }
                Err(err) => match state.last_read.get(&key).cloned() {
                    None => Err(err),
                    Some(last) => {
                        let now = inner.clock.now();
                        if is_current {
                            let entry = ConfigEntry {
                                value: last.value.clone(),
                                read_under: None,
                                checked_at: now,
                            };
                            state.cache.set(&key, entry, FAILED_READ_RETRY, now);
                        }
                        Self::log_failed_read(&inner, &mut state, &key, last.read_at, &err, now);
                        Ok(last.value)
                    }
                },
            };
            if is_current {
                state.stop_loading(&key);
            }
            answer
        }
        .boxed()
        .shared()
    }

    async fn still_holds(
        &self,
        key: &str,
        entry: &ConfigEntry<T>,
        version: Option<&ConfigVersion>,
    ) -> bool {
        let Some(read_under) = &entry.read_under else {
            return true;
        };
        let now = self.inner.clock.now();
        let Some(version) = version else {
            return now.saturating_duration_since(entry.checked_at) <= self.inner.ttl;
        };
        let unreadable_since = self.inner.state.lock().version_unreadable_at;
        if unreadable_since.is_some_and(|at| entry.checked_at <= at)
            || read_under.version.every_project_generation != version.every_project_generation
        {
            return false;
        }
        if read_under.version.kind_generation == version.kind_generation {
            self.checked(key, read_under, None, now);
            return true;
        }
        let project_version = self
            .inner
            .versions
            .project_version(self.inner.kind, key)
            .await;
        match project_version {
            Some(project_version) if project_version == read_under.project_version => {
                let now_read = ReadUnder {
                    version: version.clone(),
                    project_version,
                };
                self.checked(key, read_under, Some(now_read), now);
                true
            }
            _ => false,
        }
    }

    /// The entry read under `read_under` still holds at `now`, under `now_read` if it moved on.
    fn checked(
        &self,
        key: &str,
        read_under: &ReadUnder,
        now_read: Option<ReadUnder>,
        now: Instant,
    ) {
        let mut state = self.inner.state.lock();
        if let Some(entry) = state
            .cache
            .get_mut(key, now)
            .filter(|entry| entry.read_under.as_ref() == Some(read_under))
        {
            entry.checked_at = entry.checked_at.max(now);
            if let Some(now_read) = now_read {
                entry.read_under = Some(now_read);
            }
        }
    }

    fn remember(
        inner: &PipelineCacheInner<T>,
        state: &mut ConfigCacheState<T>,
        key: &str,
        value: T,
        now: Instant,
    ) {
        state.forget_last_read(key);
        let order = state.next();
        state.last_read_order.insert(order, key.to_string());
        state.last_read.insert(
            key.to_string(),
            LastConfigRead {
                value,
                read_at: now,
                order,
            },
        );
        if state.last_read.len() > inner.max_entries {
            let oldest = state
                .last_read_order
                .pop_first()
                .map(|(_, oldest)| oldest)
                .unwrap_or_default();
            state.last_read.remove(&oldest);
        }
        // The ones read longest ago make room, and are read again for their next batch.
        let bytes_of = |last: &LastConfigRead<T>| (inner.bytes_of)(&last.value);
        let mut kept: usize = state.last_read.values().map(bytes_of).sum();
        while kept > inner.most_bytes {
            let Some((_, oldest)) = state.last_read_order.pop_first() else {
                break;
            };
            kept -= state.last_read.remove(&oldest).as_ref().map_or(0, bytes_of);
            state.cache.delete(&oldest);
        }
    }

    fn log_failed_read(
        inner: &PipelineCacheInner<T>,
        state: &mut ConfigCacheState<T>,
        key: &str,
        read_at: Instant,
        err: &ConfigReadError,
        now: Instant,
    ) {
        if state.failed_read_logged_at.is_some_and(|logged_at| {
            now.saturating_duration_since(logged_at) < FAILED_READ_LOG_INTERVAL
        }) {
            state.failed_reads_not_logged += 1;
            return;
        }
        let not_logged = std::mem::take(&mut state.failed_reads_not_logged);
        state.failed_read_logged_at = Some(now);
        let what = inner.what;
        // Rounded to the second, as Node rounds it.
        let read_ago = (now.saturating_duration_since(read_at).as_millis() + 500) / 1000;
        let retry = FAILED_READ_RETRY.as_secs();
        let since = if not_logged > 0 {
            format!(" ({not_logged} more failed since the last report)")
        } else {
            String::new()
        };
        let message = format!(
            "Telemetry ingest: could not read the {what} of project {key}; the {what} it read {read_ago} s ago are used until they can be read, tried again every {retry} s{since}"
        );
        tracing::warn!(error = %err, "{message}");
    }
}

/// Reads which projects have an enabled row of `table`
/// (`ConfiguredProjects.readProjectIds`): their ids, in lower case. A
/// soft-deleted row is left out, as in any read of the model.
pub fn pg_project_set_read(pool: PgPool, table: &str) -> ProjectSetRead {
    let sql: Arc<str> = format!(
        r#"SELECT DISTINCT "projectId"::text AS project_id FROM "{table}" WHERE "isEnabled" = true AND "deletedAt" IS NULL"#
    )
    .into();
    Arc::new(move || {
        let pool = pool.clone();
        let sql = Arc::clone(&sql);
        async move {
            let ids: Vec<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_all(&pool)
                .await?;
            Ok(ids
                .into_iter()
                .flatten()
                .map(|id| id.to_lowercase())
                .collect::<HashSet<String>>())
        }
        .boxed()
    })
}

/// When a surface last said it could not load a kind, and how many batches
/// it did not say so of since.
#[derive(Debug, Clone, Copy)]
struct FailedLoadLog {
    logged_at: Instant,
    not_logged: u64,
}

/// Says a batch went without a kind of its project's configuration, which
/// could not be read, or was held back for it, as Node's
/// `loadProjectConfigOrNone` says it: once a minute at most for each
/// surface, kind and outcome, with how many more batches did since.
pub struct FailedLoads {
    clock: Arc<dyn CacheClock>,
    logs: Mutex<HashMap<String, FailedLoadLog>>,
}

impl fmt::Debug for FailedLoads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FailedLoads").finish_non_exhaustive()
    }
}

impl FailedLoads {
    /// Says so by `clock`.
    pub fn new(clock: Arc<dyn CacheClock>) -> Self {
        Self {
            clock,
            logs: Mutex::new(HashMap::new()),
        }
    }

    /// A batch that came in at `surface` ("OTLP logs") is ingested without
    /// its project's `what` ("log pipelines").
    pub fn without(&self, surface: &str, what: &str, project_id: &str, err: &ConfigReadError) {
        let Some(not_logged) = self.due(surface, what, "without") else {
            return;
        };
        let since = if not_logged > 0 {
            format!(" ({not_logged} more batches went without their {what} since the last report)")
        } else {
            String::new()
        };
        let message = format!(
            "{surface}: could not load the {what} of project {project_id}; this batch is ingested without them{since}"
        );
        tracing::error!(error = %err, "{message}");
    }

    /// A batch is not stored while its project's `what` cannot be had, and is
    /// tried again.
    pub fn held_back(&self, surface: &str, what: &str, project_id: &str, err: &ConfigReadError) {
        let Some(not_logged) = self.due(surface, what, "held back") else {
            return;
        };
        let since = if not_logged > 0 {
            format!(" ({not_logged} more batches were held back for their {what} since the last report)")
        } else {
            String::new()
        };
        let message = format!(
            "{surface}: the {what} of project {project_id} are not available; this batch is not stored without them, and is tried again{since}"
        );
        tracing::warn!(error = %err, "{message}");
    }

    /// How many batches went unsaid since the last time, when it is time to
    /// say it again.
    fn due(&self, surface: &str, what: &str, outcome: &str) -> Option<u64> {
        let key = format!("{surface}\n{what}\n{outcome}");
        let now = self.clock.now();
        let mut logs = self.logs.lock();
        let not_logged = match logs.get_mut(&key) {
            Some(last)
                if now.saturating_duration_since(last.logged_at) < FAILED_LOAD_LOG_INTERVAL =>
            {
                last.not_logged += 1;
                return None;
            }
            Some(last) => last.not_logged,
            None => 0,
        };
        logs.insert(
            key,
            FailedLoadLog {
                logged_at: now,
                not_logged: 0,
            },
        );
        Some(not_logged)
    }
}
