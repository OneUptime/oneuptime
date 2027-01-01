//! What ingest reads of the projects' telemetry configuration, and how long
//! it goes by what it read, as Node's ingest does (`TelemetryConfigVersions`,
//! `ProjectSet`, `ConfiguredProjects`, `PipelineCache`): the versions under
//! the Valkey keys Node's own code names (the fixture, printed by ts-node),
//! which projects have a kind, and each project's configuration of it, with
//! the time a test's own and Valkey stood in for by a cache that fails when
//! told to.
use crate::logged::Logged;
use async_trait::async_trait;
use futures::FutureExt;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::written_rows::{RowsWritten, WrittenRowsListener};
use ou_db_pg::{find_table, PgHookRegistry};
use ou_telemetry::telemetry_config::{
    announce_writes, reads_only_its_kind, ConfigLoad, ConfigReadError, ConfiguredProjects,
    FailedLoads, PipelineCache, ProjectIds, ProjectSet, ProjectSetRead, ProjectSetTimes,
    TelemetryConfigKind, TelemetryConfigVersions, CONFIGURED_PROJECTS_FAILED_READ_TTL,
    CONFIGURED_PROJECTS_MAX_STALE, CONFIGURED_PROJECTS_TTL, CONFIG_CACHE_TTL,
    CONFIG_KEPT_WHILE_UNCHANGED, DEFAULT_PROJECT_VERSION, FAILED_READ_LOG_INTERVAL,
    FAILED_READ_RETRY, GENERATION_TTL, RESEND_AFTER,
};
use ou_telemetry::ttl_cache::ManualClock;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The keys and times Node's own code names (`TelemetryConfigVersions`,
/// `CacheGenerations`, `GlobalCache.formatKey`), printed by ts-node.
const NODE_VERSIONS: &str = include_str!("../fixtures/node_telemetry_config_versions.json");

const KINDS: [TelemetryConfigKind; 8] = TelemetryConfigKind::ALL;

const KIND: TelemetryConfigKind = TelemetryConfigKind::LogScrubRules;

/// Valkey, as a test needs it: its writes refused while told to, and its
/// reads of the keys that start with a prefix refused, or the next one held
/// until let go.
struct TestValkey {
    kept: LocalCacheBackend,
    refuse_writes: AtomicBool,
    refuse_reads_of: Mutex<Option<String>>,
    hold_read_of: Mutex<Option<String>>,
    held: Notify,
    let_go: Notify,
}

impl TestValkey {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            kept: LocalCacheBackend::new(1_000),
            refuse_writes: AtomicBool::new(false),
            refuse_reads_of: Mutex::new(None),
            hold_read_of: Mutex::new(None),
            held: Notify::new(),
            let_go: Notify::new(),
        })
    }

    fn hold_read_of(&self, prefix: &str) {
        *self.hold_read_of.lock() = Some(prefix.to_string());
    }

    fn refuse_writes(&self, refuse: bool) {
        self.refuse_writes.store(refuse, Ordering::SeqCst);
    }

    fn refuse_reads_of(&self, prefix: Option<&str>) {
        *self.refuse_reads_of.lock() = prefix.map(str::to_string);
    }
}

#[async_trait]
impl CacheBackend for TestValkey {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        let refused = self
            .refuse_reads_of
            .lock()
            .as_deref()
            .is_some_and(|prefix| key.starts_with(prefix));
        if refused {
            return Err(CacheError::Backend("Valkey is down".into()));
        }
        let held = {
            let mut hold = self.hold_read_of.lock();
            let holds = hold
                .as_deref()
                .is_some_and(|prefix| key.starts_with(prefix));
            holds && hold.take().is_some()
        };
        if held {
            self.held.notify_one();
            self.let_go.notified().await;
        }
        self.kept.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        if self.refuse_writes.load(Ordering::SeqCst) {
            return Err(CacheError::Backend("Valkey is down".into()));
        }
        self.kept.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.kept.delete(key).await
    }
}

/// Valkey's generation keys, and its projects' version keys.
const GENERATION_KEYS: &str = "telemetry-config-generation";
const PROJECT_VERSION_KEYS: &str = "telemetry-config-version";

fn versions_on(valkey: &Arc<TestValkey>, clock: &Arc<ManualClock>) -> Arc<TelemetryConfigVersions> {
    Arc::new(TelemetryConfigVersions::new(
        Some(valkey.clone()),
        None,
        clock.clone(),
    ))
}

/// Waits, a few seconds at most, until `done`.
async fn eventually(mut done: impl FnMut() -> bool) -> TestResult {
    for _ in 0..500 {
        if done() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err("not done in time".into())
}

/// Lets the tasks the test started run until they wait.
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

fn ids(projects: &[&str]) -> HashSet<String> {
    projects.iter().map(|project| project.to_string()).collect()
}

fn as_set(projects: Option<ProjectIds>) -> Option<HashSet<String>> {
    projects.map(|projects| projects.as_ref().clone())
}

#[tokio::test]
async fn versions_are_kept_under_the_keys_node_names() -> TestResult {
    let node: Value = serde_json::from_str(NODE_VERSIONS)?;
    assert_eq!(node["defaultProjectVersion"], DEFAULT_PROJECT_VERSION);
    assert_eq!(
        node["configKeptWhileUnchangedMs"],
        u64::try_from(CONFIG_KEPT_WHILE_UNCHANGED.as_millis())?
    );
    assert_eq!(node["generationTtlSeconds"], GENERATION_TTL.as_secs());
    let resend_after_ms = RESEND_AFTER
        .iter()
        .map(|after| u64::try_from(after.as_millis()))
        .collect::<Result<Vec<u64>, _>>()?;
    assert_eq!(node["resendAfterMs"], json!(resend_after_ms));
    let project = node["project"].as_str().ok_or("a project")?;
    let named = node["kinds"].as_array().ok_or("the kinds")?;
    assert_eq!(named.len(), KINDS.len());

    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    assert!(format!("{versions:?}").contains("TelemetryConfigVersions"));
    for (kind, named) in KINDS.into_iter().zip(named) {
        assert_eq!(named["kind"], kind.slug());
        let kind_key = named["kindGenerationKey"].as_str().ok_or("a key")?;
        let every_project_key = named["everyProjectGenerationKey"].as_str().ok_or("a key")?;
        let project_key = named["projectVersionKey"].as_str().ok_or("a key")?;

        // No write recorded: Node's default.
        assert_eq!(
            versions.project_version(kind, project).await.as_deref(),
            Some(DEFAULT_PROJECT_VERSION)
        );
        let before = versions.version(kind).await.ok_or("a version")?;

        // A change of the project: its version, then the kind's generation.
        versions.changed(kind, &[project.to_string()]).await;
        let project_version = valkey.kept.get(project_key).await?.ok_or("a version")?;
        assert_eq!(
            versions.project_version(kind, project).await,
            Some(project_version)
        );
        let kind_generation = valkey.kept.get(kind_key).await?.ok_or("a generation")?;
        let after = versions.version(kind).await.ok_or("a version")?;
        assert_eq!(after.kind_generation, format!("{kind_generation}.0"));
        assert_ne!(after.kind_generation, before.kind_generation);
        assert_eq!(
            after.every_project_generation,
            before.every_project_generation
        );

        // A change no project is known of: every project's generation.
        versions.changed(kind, &[" ".to_string()]).await;
        let every_project = valkey
            .kept
            .get(every_project_key)
            .await?
            .ok_or("a generation")?;
        let all = versions.version(kind).await.ok_or("a version")?;
        assert_eq!(all.every_project_generation, format!("{every_project}.0"));

        // What Node writes is read as it is: a project's version at once, the
        // kind's generation within the second a shared part is kept.
        valkey
            .kept
            .set(project_key, "mknode-1".into(), GENERATION_TTL)
            .await?;
        assert_eq!(
            versions.project_version(kind, project).await.as_deref(),
            Some("mknode-1")
        );
        valkey
            .kept
            .set(project_key, String::new(), GENERATION_TTL)
            .await?;
        assert_eq!(
            versions.project_version(kind, project).await.as_deref(),
            Some(DEFAULT_PROJECT_VERSION)
        );
        valkey
            .kept
            .set(kind_key, "mknode-2".into(), GENERATION_TTL)
            .await?;
        clock.advance(Duration::from_millis(1_001));
        let node_changed = versions.version(kind).await.ok_or("a version")?;
        assert_eq!(node_changed.kind_generation, "mknode-2.0");
    }

    // What each kind is, as Node's loaders name it in the log.
    let what: Vec<&str> = KINDS.iter().map(|kind| kind.what()).collect();
    assert_eq!(
        what,
        [
            "log pipelines",
            "log drop filters",
            "log scrub rules",
            "trace pipelines",
            "trace drop filters",
            "trace scrub rules",
            "metric pipeline rules",
            "LLM model prices",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn without_valkey_or_while_it_does_not_answer_no_version_is_known() -> TestResult {
    let clock = ManualClock::new();
    let (logged, _guard) = Logged::start();
    // Single-node install without Valkey (#21812): no shared version is known, and local changes
    // count without Valkey warnings or retry loops.
    let versions = TelemetryConfigVersions::new(None, None, clock.clone())
        .with_resend_after(vec![Duration::from_millis(1)]);
    assert_eq!(versions.version(KIND).await, None);
    assert_eq!(versions.project_version(KIND, "p").await, None);
    versions.changed(KIND, &["p".into()]).await;
    assert!(!versions.has_pending_resend());
    assert!(
        logged.with("Valkey did not take").is_empty(),
        "{:?}",
        logged.lines()
    );

    // With Valkey refusing writes: a change that cannot be told is let go after the last try,
    // and an empty resend schedule falls back to Node's defaults (told again at least once).
    let valkey = TestValkey::new();
    valkey.refuse_writes(true);
    let versions = TelemetryConfigVersions::new(Some(valkey.clone()), None, clock.clone())
        .with_resend_after(vec![Duration::from_millis(1)]);
    versions.changed(KIND, &["p".into()]).await;
    eventually(|| !versions.has_pending_resend()).await?;

    let versions = TelemetryConfigVersions::new(Some(valkey.clone()), None, clock.clone())
        .with_resend_after(Vec::new());
    versions.changed(KIND, &["p".into()]).await;
    assert!(versions.has_pending_resend());

    valkey.refuse_writes(false);
    let versions = versions_on(&valkey, &clock);
    valkey.refuse_reads_of(Some("telemetry-config"));
    assert_eq!(versions.version(KIND).await, None);
    assert_eq!(versions.project_version(KIND, "p").await, None);
    Ok(())
}

#[tokio::test]
async fn a_change_valkey_did_not_take_is_told_it_again() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = TelemetryConfigVersions::new(Some(valkey.clone()), None, clock.clone())
        .with_resend_after(vec![Duration::from_millis(20); 3]);
    let every_project_key = format!("{GENERATION_KEYS}-{}:*", KIND.slug());
    let (logged, _guard) = Logged::start();

    // The projects' versions are not taken: every project's is read again,
    // once Valkey takes that.
    valkey.refuse_writes(true);
    versions.changed(KIND, &["p".into(), "P".into()]).await;
    assert!(versions.has_pending_resend());
    let said = logged.with("Telemetry configuration: Valkey did not take");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(
        "Telemetry configuration: Valkey did not take which projects' log-scrub-rules changed, so every project's log-scrub-rules is read again: "
    ));
    let gen_said =
        logged.with("Generations of projects' telemetry configuration: Valkey did not take");
    assert_eq!(gen_said.len(), 1, "{gen_said:?}");
    clock.advance(Duration::from_secs(2));
    valkey.refuse_writes(false);
    eventually(|| !versions.has_pending_resend()).await?;
    assert!(valkey.kept.get(&every_project_key).await?.is_some());

    // One it never takes is let go after the last time.
    valkey.refuse_writes(true);
    versions.changed_for_every_project(KIND).await;
    assert!(versions.has_pending_resend());
    eventually(|| !versions.has_pending_resend()).await?;

    // A newer change is told in place of the one before.
    let versions = TelemetryConfigVersions::new(Some(valkey.clone()), None, clock.clone())
        .with_resend_after(vec![Duration::from_millis(50); 2]);
    versions.changed_for_every_project(KIND).await;
    versions.changed_for_every_project(KIND).await;
    assert!(versions.has_pending_resend());
    eventually(|| !versions.has_pending_resend()).await?;

    // A change taken at once leaves nothing to tell.
    valkey.refuse_writes(false);
    versions.changed(KIND, &["p".into()]).await;
    assert!(!versions.has_pending_resend());
    Ok(())
}

#[test]
fn without_a_runtime_a_change_is_told_when_read_next() -> TestResult {
    let valkey = TestValkey::new();
    let versions = TelemetryConfigVersions::new(Some(valkey.clone()), None, ManualClock::new());
    valkey.refuse_writes(true);
    futures::executor::block_on(versions.changed_for_every_project(KIND));
    assert!(!versions.has_pending_resend());
    Ok(())
}

/// Which projects have rows, as a test says, counting its reads; failing,
/// or waiting to be let go, when told to.
#[derive(Default)]
struct Rows {
    projects: Mutex<HashSet<String>>,
    reads: AtomicUsize,
    ended: AtomicUsize,
    fail: AtomicBool,
    hold: AtomicBool,
    held: Notify,
    let_go: Notify,
}

impl Rows {
    fn with(projects: &[&str]) -> Arc<Self> {
        let rows = Arc::new(Self::default());
        *rows.projects.lock() = ids(projects);
        rows
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn read(self: &Arc<Self>) -> ProjectSetRead {
        let rows = Arc::clone(self);
        Arc::new(move || {
            let rows = Arc::clone(&rows);
            async move {
                rows.reads.fetch_add(1, Ordering::SeqCst);
                let projects = rows.projects.lock().clone();
                if rows.hold.swap(false, Ordering::SeqCst) {
                    rows.held.notify_one();
                    rows.let_go.notified().await;
                }
                rows.ended.fetch_add(1, Ordering::SeqCst);
                if rows.fail.load(Ordering::SeqCst) {
                    return Err(ConfigReadError::Unreadable("Postgres is down".into()));
                }
                Ok(projects)
            }
            .boxed()
        })
    }
}

fn project_set(rows: &Arc<Rows>, clock: &Arc<ManualClock>) -> ProjectSet {
    ProjectSet::new(
        "which projects have log scrub rules",
        rows.read(),
        ProjectSetTimes {
            ttl: CONFIGURED_PROJECTS_TTL,
            failed_read_ttl: CONFIGURED_PROJECTS_FAILED_READ_TTL,
            max_stale: CONFIGURED_PROJECTS_MAX_STALE,
            versioned_ttl: CONFIG_KEPT_WHILE_UNCHANGED,
        },
        clock.clone(),
    )
}

#[tokio::test]
async fn a_set_read_without_a_version_is_kept_a_minute_and_read_again_meanwhile() -> TestResult {
    let clock = ManualClock::new();
    let rows = Rows::with(&["p1"]);
    let set = project_set(&rows, &clock);
    assert!(format!("{set:?}").contains("log scrub rules"));

    assert_eq!(as_set(set.get_if_read(None).await), Some(ids(&["p1"])));
    assert_eq!(as_set(set.get_if_read(None).await), Some(ids(&["p1"])));
    assert_eq!(rows.reads(), 1);

    // Past its time, it is answered while it is read again, once at a time.
    rows.projects.lock().insert("p2".into());
    clock.advance(CONFIGURED_PROJECTS_TTL + Duration::from_secs(1));
    rows.hold.store(true, Ordering::SeqCst);
    assert_eq!(as_set(set.get_if_read(None).await), Some(ids(&["p1"])));
    tokio::time::timeout(Duration::from_secs(5), rows.held.notified()).await?;
    assert_eq!(as_set(set.get_if_read(None).await), Some(ids(&["p1"])));
    assert_eq!(rows.reads(), 2);
    rows.let_go.notify_one();
    eventually(|| {
        set.get_if_read(None)
            .now_or_never()
            .flatten()
            .is_some_and(|p| p.len() == 2)
    })
    .await?;

    // Too far past its time, the read is waited for.
    rows.projects.lock().insert("p3".into());
    clock.advance(CONFIGURED_PROJECTS_TTL + CONFIGURED_PROJECTS_MAX_STALE + Duration::from_secs(1));
    assert_eq!(
        as_set(set.get_if_read(None).await),
        Some(ids(&["p1", "p2", "p3"]))
    );
    assert_eq!(rows.reads(), 3);
    Ok(())
}

#[tokio::test]
async fn a_set_that_cannot_be_read_answers_the_last_read_or_nothing() -> TestResult {
    let clock = ManualClock::new();
    let rows = Rows::with(&["p1"]);
    let set = project_set(&rows, &clock);
    let (logged, _guard) = Logged::start();

    // Never read: not known, and not read again for a while.
    rows.fail.store(true, Ordering::SeqCst);
    assert_eq!(as_set(set.get_if_read(None).await), None);
    assert_eq!(as_set(set.get_if_read(None).await), None);
    assert_eq!(rows.reads(), 1);
    let said = logged.with("could not read which projects");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(
        "Telemetry ingest: could not read which projects have log scrub rules; what was read last is used, or each project is read on its own until it can be"
    ));
    assert!(said[0].contains("error=Postgres is down"));
    clock.advance(
        CONFIGURED_PROJECTS_FAILED_READ_TTL
            + CONFIGURED_PROJECTS_MAX_STALE
            + Duration::from_secs(1),
    );
    rows.fail.store(false, Ordering::SeqCst);
    assert_eq!(as_set(set.get_if_read(None).await), Some(ids(&["p1"])));

    // Read once: what was read last, through a forget too.
    set.forget();
    rows.fail.store(true, Ordering::SeqCst);
    assert_eq!(as_set(set.get_if_read(None).await), Some(ids(&["p1"])));
    Ok(())
}

#[tokio::test]
async fn a_set_read_under_a_version_is_kept_while_the_version_stands() -> TestResult {
    let clock = ManualClock::new();
    let rows = Rows::with(&["p1"]);
    let set = project_set(&rows, &clock);

    assert_eq!(
        as_set(set.get_if_read(Some("v1")).await),
        Some(ids(&["p1"]))
    );
    clock.advance(CONFIGURED_PROJECTS_TTL * 2);
    assert_eq!(
        as_set(set.get_if_read(Some("v1")).await),
        Some(ids(&["p1"]))
    );
    assert_eq!(rows.reads(), 1);

    // Another version: read again, and waited for.
    rows.projects.lock().insert("p2".into());
    assert_eq!(
        as_set(set.get_if_read(Some("v2")).await),
        Some(ids(&["p1", "p2"]))
    );
    assert_eq!(rows.reads(), 2);

    // The same version, at most ten minutes.
    clock.advance(CONFIG_KEPT_WHILE_UNCHANGED);
    set.get_if_read(Some("v2")).await;
    assert_eq!(rows.reads(), 3);

    // A read that fails is answered under any version until it is tried again.
    rows.fail.store(true, Ordering::SeqCst);
    set.get_if_read(Some("v3")).await;
    assert_eq!(rows.reads(), 4);
    assert_eq!(
        as_set(set.get_if_read(Some("v4")).await),
        Some(ids(&["p1", "p2"]))
    );
    assert_eq!(rows.reads(), 4);
    clock.advance(CONFIGURED_PROJECTS_FAILED_READ_TTL + Duration::from_secs(1));
    rows.fail.store(false, Ordering::SeqCst);
    set.get_if_read(Some("v4")).await;
    assert_eq!(rows.reads(), 5);
    Ok(())
}

#[tokio::test]
async fn reads_of_a_set_that_overlap_share_one_and_a_forgotten_one_stores_nothing() -> TestResult {
    let clock = ManualClock::new();
    let rows = Rows::with(&["p1"]);
    let set = project_set(&rows, &clock);

    for version in [Some("v1"), None] {
        let reads = rows.reads();
        rows.hold.store(true, Ordering::SeqCst);
        let first = tokio::spawn({
            let set = set.clone();
            async move { set.get_if_read(version).await }
        });
        tokio::time::timeout(Duration::from_secs(5), rows.held.notified()).await?;
        let second = tokio::spawn({
            let set = set.clone();
            async move { set.get_if_read(version).await }
        });
        settle().await;
        rows.let_go.notify_one();
        let first = tokio::time::timeout(Duration::from_secs(5), first).await??;
        let second = tokio::time::timeout(Duration::from_secs(5), second).await??;
        assert_eq!(as_set(first), Some(ids(&["p1"])));
        assert_eq!(as_set(second), Some(ids(&["p1"])));
        assert_eq!(rows.reads(), reads + 1);
        set.forget();
    }

    // Forgotten while it was read: what it read is not kept.
    rows.hold.store(true, Ordering::SeqCst);
    let read = tokio::spawn({
        let set = set.clone();
        async move { set.get_if_read(None).await }
    });
    tokio::time::timeout(Duration::from_secs(5), rows.held.notified()).await?;
    set.forget();
    rows.let_go.notify_one();
    tokio::time::timeout(Duration::from_secs(5), read).await??;
    set.get_if_read(None).await;
    assert_eq!(rows.reads(), 4);
    Ok(())
}

/// Whoever asked for it may be gone before it ends: a sender that hung up, a limit that ran out.
#[tokio::test]
async fn a_read_of_a_set_whose_asker_left_still_ends() -> TestResult {
    let clock = ManualClock::new();
    let rows = Rows::with(&["p1"]);
    let set = project_set(&rows, &clock);
    for version in [Some("v1"), None] {
        let reads = rows.reads();
        rows.hold.store(true, Ordering::SeqCst);
        let left = tokio::spawn({
            let set = set.clone();
            async move { set.get_if_read(version).await }
        });
        tokio::time::timeout(Duration::from_secs(5), rows.held.notified()).await?;
        left.abort();
        assert!(left.await.is_err_and(|left| left.is_cancelled()));
        rows.let_go.notify_one();
        eventually(|| rows.ended.load(Ordering::SeqCst) == reads + 1).await?;
        // What it found is kept.
        assert_eq!(as_set(set.get_if_read(version).await), Some(ids(&["p1"])));
        assert_eq!(rows.reads(), reads + 1, "{version:?}");
        set.forget();
    }
    Ok(())
}

#[tokio::test]
async fn configured_projects_say_which_projects_have_a_kind() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let rows = Rows::with(&["5d2b8c9e-0f1a-4b3c-8d7e-6f5a4b3c2d1e"]);
    let configured = ConfiguredProjects::new(KIND, versions.clone(), rows.read(), clock.clone());
    assert!(format!("{configured:?}").contains("LogScrubRules"));

    assert_eq!(
        configured.has("5D2B8C9E-0F1A-4B3C-8D7E-6F5A4B3C2D1E").await,
        Some(true)
    );
    assert_eq!(configured.has("other").await, Some(false));
    assert!(!configured.may_have("other").await);
    assert!(
        configured
            .may_have("5d2b8c9e-0f1a-4b3c-8d7e-6f5a4b3c2d1e")
            .await
    );
    assert_eq!(rows.reads(), 1);

    // Read again once a write of the kind says so.
    rows.projects.lock().insert("other".into());
    versions.changed(KIND, &["other".into()]).await;
    assert_eq!(configured.has("other").await, Some(true));
    assert_eq!(rows.reads(), 2);

    // While where the kind stands cannot be read: a minute, as without one...
    valkey.refuse_reads_of(Some(GENERATION_KEYS));
    clock.advance(Duration::from_secs(2));
    assert_eq!(configured.has("other").await, Some(true));
    assert_eq!(rows.reads(), 2);
    clock.advance(CONFIGURED_PROJECTS_TTL + CONFIGURED_PROJECTS_MAX_STALE);
    assert_eq!(configured.has("other").await, Some(true));
    assert_eq!(configured.has("other").await, Some(true));
    assert_eq!(rows.reads(), 3);
    // ...and read again once it can be: a change may never have been told.
    valkey.refuse_reads_of(None);
    clock.advance(Duration::from_secs(2));
    assert_eq!(configured.has("other").await, Some(true));
    assert_eq!(rows.reads(), 4);

    // Never read: not known, so a project may have some.
    let rows = Rows::with(&[]);
    rows.fail.store(true, Ordering::SeqCst);
    let configured = ConfiguredProjects::new(KIND, versions, rows.read(), clock.clone());
    assert_eq!(configured.has("other").await, None);
    assert!(configured.may_have("other").await);
    Ok(())
}

/// A project's configuration, as a test says, counting its loads; failing,
/// or waiting to be let go, when told to.
#[derive(Default)]
struct Loads {
    value: Mutex<Vec<String>>,
    loads: AtomicUsize,
    ended: AtomicUsize,
    fail: AtomicBool,
    hold: AtomicBool,
    held: Notify,
    let_go: Notify,
}

impl Loads {
    fn with(value: &str) -> Arc<Self> {
        let loads = Arc::new(Self::default());
        *loads.value.lock() = vec![value.to_string()];
        loads
    }

    fn loads(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }

    fn set(&self, value: &str) {
        *self.value.lock() = vec![value.to_string()];
    }

    fn load(self: &Arc<Self>) -> impl FnOnce() -> ConfigLoad<Vec<String>> {
        let loads = Arc::clone(self);
        move || {
            async move {
                loads.loads.fetch_add(1, Ordering::SeqCst);
                let value = loads.value.lock().clone();
                if loads.hold.swap(false, Ordering::SeqCst) {
                    loads.held.notify_one();
                    loads.let_go.notified().await;
                }
                loads.ended.fetch_add(1, Ordering::SeqCst);
                if loads.fail.load(Ordering::SeqCst) {
                    return Err(ConfigReadError::Unreadable("Postgres is down".into()));
                }
                Ok(value)
            }
            .boxed()
        }
    }
}

type Cache = Arc<PipelineCache<Vec<String>>>;

fn cache_of(
    versions: &Arc<TelemetryConfigVersions>,
    clock: &Arc<ManualClock>,
    max_entries: usize,
) -> Cache {
    Arc::new(PipelineCache::new(
        "log scrub rules",
        KIND,
        versions.clone(),
        max_entries,
        CONFIG_CACHE_TTL,
        reads_only_its_kind,
        clock.clone(),
    ))
}

#[tokio::test]
async fn the_configurations_of_all_projects_are_kept_up_to_a_size() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let cache = PipelineCache::new(
        "log scrub rules",
        KIND,
        versions.clone(),
        10,
        CONFIG_CACHE_TTL,
        reads_only_its_kind,
        clock.clone(),
    );
    let cache: Cache = Arc::new(cache.up_to(10, |rules: &Vec<String>| rules.concat().len()));
    let loads = Loads::with("four");
    for (project, reads) in [
        ("p1", 1),
        ("p2", 2),
        ("p1", 2),
        ("p3", 3),
        ("p2", 3),
        ("p1", 4),
    ] {
        assert_eq!(get(&cache, project, &loads).await?, "four");
        assert_eq!(loads.loads(), reads, "{project}");
    }
    Ok(())
}

async fn get(cache: &Cache, key: &str, loads: &Arc<Loads>) -> Result<String, ConfigReadError> {
    Ok(cache.get_or_load(key, loads.load()).await?.join(","))
}

fn spawn_get(
    cache: &Cache,
    key: &str,
    loads: &Arc<Loads>,
) -> tokio::task::JoinHandle<Result<String, ConfigReadError>> {
    let cache = Arc::clone(cache);
    let key = key.to_string();
    let loads = Arc::clone(loads);
    tokio::spawn(async move { get(&cache, &key, &loads).await })
}

#[tokio::test]
async fn a_projects_configuration_is_kept_until_a_write_says_it_changed() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let cache = cache_of(&versions, &clock, 10);
    assert!(format!("{cache:?}").contains("log scrub rules"));
    let loads = Loads::with("a");

    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    clock.advance(Duration::from_secs(5 * 60));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 1);

    // Another project's change: this one's version is read, and still holds.
    loads.set("b");
    versions.changed(KIND, &["p2".into()]).await;
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 1);

    // Its own change: read again.
    versions.changed(KIND, &["p1".into()]).await;
    assert_eq!(get(&cache, "p1", &loads).await?, "b");
    assert_eq!(loads.loads(), 2);

    // A change of no project known: read again.
    loads.set("c");
    versions.changed_for_every_project(KIND).await;
    assert_eq!(get(&cache, "p1", &loads).await?, "c");

    // Ten minutes at most.
    loads.set("d");
    clock.advance(CONFIG_KEPT_WHILE_UNCHANGED + Duration::from_secs(1));
    assert_eq!(get(&cache, "p1", &loads).await?, "d");
    assert_eq!(loads.loads(), 4);

    // What depends on more than the kind's rows is kept a minute at most.
    let partly: Cache = Arc::new(PipelineCache::new(
        "log pipelines",
        TelemetryConfigKind::LogPipelines,
        versions.clone(),
        10,
        CONFIG_CACHE_TTL,
        |value: &Vec<String>| value.is_empty(),
        clock.clone(),
    ));
    assert_eq!(get(&partly, "p1", &loads).await?, "d");
    clock.advance(CONFIG_CACHE_TTL + Duration::from_secs(1));
    assert_eq!(get(&partly, "p1", &loads).await?, "d");
    assert_eq!(loads.loads(), 6);
    Ok(())
}

#[tokio::test]
async fn while_where_the_kind_stands_cannot_be_read_a_projects_is_kept_a_minute() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let cache = cache_of(&versions, &clock, 10);
    let loads = Loads::with("a");

    // Read without a version: a minute.
    valkey.refuse_reads_of(Some(GENERATION_KEYS));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    clock.advance(Duration::from_secs(30));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 1);
    clock.advance(Duration::from_secs(31));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 2);

    // Read under a version, then none can be read: a minute from when it was
    // last known current...
    valkey.refuse_reads_of(None);
    cache.forget("p1");
    clock.advance(Duration::from_secs(2));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 3);
    valkey.refuse_reads_of(Some(GENERATION_KEYS));
    clock.advance(Duration::from_secs(2));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 3);
    clock.advance(Duration::from_secs(59));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 4);

    // ...and once one can be read again, it is read again.
    cache.forget("p1");
    valkey.refuse_reads_of(None);
    clock.advance(Duration::from_secs(2));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 5);
    valkey.refuse_reads_of(Some(GENERATION_KEYS));
    clock.advance(Duration::from_secs(2));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    valkey.refuse_reads_of(None);
    clock.advance(Duration::from_secs(2));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 6);

    // Where the project stood cannot be read: a minute, whatever changes.
    cache.forget("p1");
    valkey.refuse_reads_of(Some(PROJECT_VERSION_KEYS));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    loads.set("b");
    versions.changed(KIND, &["p1".into()]).await;
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 7);
    clock.advance(Duration::from_secs(61));
    assert_eq!(get(&cache, "p1", &loads).await?, "b");

    // The kind changed, and where the project stands cannot be read: read again.
    valkey.refuse_reads_of(None);
    cache.forget("p1");
    assert_eq!(get(&cache, "p1", &loads).await?, "b");
    versions.changed(KIND, &["p2".into()]).await;
    valkey.refuse_reads_of(Some(PROJECT_VERSION_KEYS));
    assert_eq!(get(&cache, "p1", &loads).await?, "b");
    assert_eq!(loads.loads(), 10);
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_answers_what_was_read_last() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let cache = cache_of(&versions, &clock, 10);
    let loads = Loads::with("a");
    let (logged, _guard) = Logged::start();

    // Never read here: nothing to fall back on.
    loads.fail.store(true, Ordering::SeqCst);
    let failed = get(&cache, "p1", &loads).await;
    assert_eq!(
        failed,
        Err(ConfigReadError::Unreadable("Postgres is down".into()))
    );
    assert_eq!(
        failed.err().map(|err| err.to_string()).as_deref(),
        Some("Postgres is down")
    );

    loads.fail.store(false, Ordering::SeqCst);
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    versions.changed(KIND, &["p1".into()]).await;
    loads.fail.store(true, Ordering::SeqCst);
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    // Tried again in ten seconds, not by every batch meanwhile.
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 3);
    clock.advance(FAILED_READ_RETRY + Duration::from_secs(1));
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    clock.advance(FAILED_READ_LOG_INTERVAL);
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 5);
    // Said once a minute, with how many more failed meanwhile, as Node says it.
    let said = logged.with("Telemetry ingest: could not read the log scrub rules of project p1;");
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].ends_with(
        "the log scrub rules it read 0 s ago are used until they can be read, tried again every 10 s error=Postgres is down"
    ), "{}", said[0]);
    assert!(said[1].ends_with(
        "the log scrub rules it read 71 s ago are used until they can be read, tried again every 10 s (1 more failed since the last report) error=Postgres is down"
    ), "{}", said[1]);

    // A project that has none of the kind any more lets what it read go.
    cache.forget("p1");
    assert!(get(&cache, "p1", &loads).await.is_err());
    Ok(())
}

#[tokio::test]
async fn loads_that_overlap_share_one_read_begun_under_the_same_version() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let cache = cache_of(&versions, &clock, 10);
    let loads = Loads::with("a");

    loads.hold.store(true, Ordering::SeqCst);
    let first = spawn_get(&cache, "p1", &loads);
    tokio::time::timeout(Duration::from_secs(5), loads.held.notified()).await?;
    let second = spawn_get(&cache, "p1", &loads);
    settle().await;
    loads.let_go.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), first).await???,
        "a"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), second).await???,
        "a"
    );
    assert_eq!(loads.loads(), 1);

    // Begun before a change: not shared, and what it read is not kept.
    versions.changed(KIND, &["p1".into()]).await;
    loads.hold.store(true, Ordering::SeqCst);
    let before = spawn_get(&cache, "p1", &loads);
    tokio::time::timeout(Duration::from_secs(5), loads.held.notified()).await?;
    versions.changed(KIND, &["p1".into()]).await;
    loads.set("b");
    assert_eq!(get(&cache, "p1", &loads).await?, "b");
    loads.let_go.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), before).await???,
        "a"
    );
    assert_eq!(get(&cache, "p1", &loads).await?, "b");
    assert_eq!(loads.loads(), 3);

    // A load stalled past the minute is not shared either; failing, it
    // answers what was read last, and keeps nothing.
    versions.changed(KIND, &["p1".into()]).await;
    loads.hold.store(true, Ordering::SeqCst);
    let stalled = spawn_get(&cache, "p1", &loads);
    tokio::time::timeout(Duration::from_secs(5), loads.held.notified()).await?;
    clock.advance(CONFIG_CACHE_TTL + Duration::from_secs(1));
    loads.set("c");
    assert_eq!(get(&cache, "p1", &loads).await?, "c");
    loads.fail.store(true, Ordering::SeqCst);
    loads.let_go.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), stalled).await???,
        "c"
    );
    loads.fail.store(false, Ordering::SeqCst);
    assert_eq!(get(&cache, "p1", &loads).await?, "c");
    assert_eq!(loads.loads(), 5);
    Ok(())
}

#[tokio::test]
async fn a_load_whose_asker_left_still_ends() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let cache = cache_of(&versions, &clock, 1);
    let loads = Loads::with("a");
    loads.hold.store(true, Ordering::SeqCst);
    let left = spawn_get(&cache, "p1", &loads);
    tokio::time::timeout(Duration::from_secs(5), loads.held.notified()).await?;
    left.abort();
    assert!(left.await.is_err_and(|left| left.is_cancelled()));
    loads.let_go.notify_one();
    eventually(|| loads.ended.load(Ordering::SeqCst) == 1).await?;
    // What it found is kept, and it gave up the one place there is for a load.
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 1);
    assert_eq!(get(&cache, "p2", &loads).await?, "a");
    assert_eq!(get(&cache, "p2", &loads).await?, "a");
    assert_eq!(loads.loads(), 2);
    Ok(())
}

#[tokio::test]
async fn at_most_so_many_projects_are_loaded_and_kept() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let cache = cache_of(&versions, &clock, 1);
    let loads = Loads::with("a");

    // A load under way holds the one slot: another project's is not kept.
    loads.hold.store(true, Ordering::SeqCst);
    let first = spawn_get(&cache, "p1", &loads);
    tokio::time::timeout(Duration::from_secs(5), loads.held.notified()).await?;
    assert_eq!(get(&cache, "p2", &loads).await?, "a");
    assert_eq!(get(&cache, "p2", &loads).await?, "a");
    assert_eq!(loads.loads(), 3);

    // Past the minute, a stalled load gives its slot up.
    clock.advance(CONFIG_CACHE_TTL + Duration::from_secs(1));
    assert_eq!(get(&cache, "p3", &loads).await?, "a");
    assert_eq!(get(&cache, "p3", &loads).await?, "a");
    assert_eq!(loads.loads(), 4);
    loads.let_go.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), first).await???,
        "a"
    );

    // What was read last is kept for one project: the newest.
    assert_eq!(get(&cache, "p4", &loads).await?, "a");
    versions.changed_for_every_project(KIND).await;
    loads.fail.store(true, Ordering::SeqCst);
    assert!(get(&cache, "p3", &loads).await.is_err());
    assert_eq!(get(&cache, "p4", &loads).await?, "a");
    Ok(())
}

#[tokio::test]
async fn a_configuration_forgotten_while_its_project_is_read_stays_forgotten() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = versions_on(&valkey, &clock);
    let cache = cache_of(&versions, &clock, 10);
    let loads = Loads::with("a");
    assert_eq!(get(&cache, "p1", &loads).await?, "a");

    // Another project's change: where this one stands is read, and while it
    // is, the project is let go of.
    versions.changed(KIND, &["p2".into()]).await;
    valkey.hold_read_of(PROJECT_VERSION_KEYS);
    let read = spawn_get(&cache, "p1", &loads);
    tokio::time::timeout(Duration::from_secs(5), valkey.held.notified()).await?;
    cache.forget("p1");
    valkey.let_go.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), read).await???,
        "a"
    );
    assert_eq!(loads.loads(), 1);
    assert_eq!(get(&cache, "p1", &loads).await?, "a");
    assert_eq!(loads.loads(), 2);
    Ok(())
}

#[test]
fn what_says_a_load_failed_names_itself_without_what_it_said() {
    let loads = FailedLoads::new(ManualClock::new());
    assert_eq!(format!("{loads:?}"), "FailedLoads { .. }");
}

#[tokio::test]
async fn a_write_of_a_table_ingest_reads_says_whose_configuration_changed() -> TestResult {
    let valkey = TestValkey::new();
    let clock = ManualClock::new();
    let versions = TelemetryConfigVersions::new(Some(valkey.clone()), None, clock.clone())
        .with_resend_after(vec![Duration::from_millis(20); 3]);
    let written = |table_name, project_ids: &[&str], columns: &[&'static str]| RowsWritten {
        table_name,
        project_ids: project_ids.iter().map(ToString::to_string).collect(),
        columns: columns.to_vec(),
        are_deleted: false,
    };
    let tables = KINDS
        .iter()
        .flat_map(|kind| kind.tables().iter().map(move |table| (*kind, *table)));
    for (kind, table) in tables {
        assert_eq!(TelemetryConfigKind::of_table(table), Some(kind));
        let before = versions.version(kind).await.ok_or("a version")?;
        let project_before = versions.project_version(kind, "p-1").await;

        // The projects its rows are in, and no other.
        versions.rows_written(written(table, &["P-1"], &[])).await;
        let made = versions.version(kind).await.ok_or("a version")?;
        assert_ne!(made.kind_generation, before.kind_generation, "{table}");
        assert_eq!(
            made.every_project_generation, before.every_project_generation,
            "{table}"
        );
        let project_made = versions.project_version(kind, "p-1").await;
        assert_ne!(project_made, project_before, "{table}");
        assert_eq!(
            versions.project_version(kind, "p-2").await.as_deref(),
            Some(DEFAULT_PROJECT_VERSION)
        );

        // What ingest counts itself, every few seconds, changes nothing.
        let counts = ["droppedCount", "lastDroppedAt"];
        versions.rows_written(written(table, &[], &counts)).await;
        assert_eq!(versions.version(kind).await, Some(made.clone()), "{table}");

        // A write that does not say whose the rows are: every project's.
        let named = ["droppedCount", "isEnabled"];
        versions.rows_written(written(table, &[], &named)).await;
        let any = versions.version(kind).await.ok_or("a version")?;
        assert_eq!(any.kind_generation, made.kind_generation, "{table}");
        assert_ne!(
            any.every_project_generation, made.every_project_generation,
            "{table}"
        );
    }

    // While Valkey is away the change is told later.
    let rules = TelemetryConfigKind::LogScrubRules;
    valkey.refuse_writes(true);
    versions
        .rows_written(written("LogScrubRule", &["p-3"], &[]))
        .await;
    assert!(versions.has_pending_resend());
    clock.advance(Duration::from_secs(2));
    valkey.refuse_writes(false);
    let told = valkey
        .kept
        .get(&format!("{GENERATION_KEYS}-{}:*", rules.slug()))
        .await?;
    eventually(|| !versions.has_pending_resend()).await?;
    assert_ne!(
        valkey
            .kept
            .get(&format!("{GENERATION_KEYS}-{}:*", rules.slug()))
            .await?,
        told
    );

    // A table ingest reads no configuration from moves nothing.
    assert_eq!(TelemetryConfigKind::of_table("Monitor"), None);
    let mut before = Vec::new();
    for kind in KINDS {
        before.push(versions.version(kind).await);
    }
    versions
        .rows_written(written("Monitor", &["p-1"], &[]))
        .await;
    for (kind, before) in KINDS.into_iter().zip(before) {
        assert_eq!(versions.version(kind).await, before);
    }
    Ok(())
}

/// A scrub rule for one service goes by the name of the service's telemetry too (#20395): a service
/// that is added, renamed or deleted has its project's scrub rules read again, and nothing else.
#[tokio::test]
async fn a_service_that_is_added_renamed_or_deleted_has_the_scrub_rules_read_again() -> TestResult {
    let versions = TelemetryConfigVersions::new(Some(TestValkey::new()), None, ManualClock::new());
    let write_changes: [(&[&'static str], bool); 4] = [
        (&[], true),
        (&["name"], true),
        (&["lastSeenAt", "telemetryServiceName"], true),
        (&["lastSeenAt", "description"], false),
    ];
    for (columns, names_it) in write_changes {
        let mut before = Vec::new();
        for kind in KINDS {
            before.push(versions.project_version(kind, "p-1").await);
        }
        let written = RowsWritten {
            table_name: "Service",
            project_ids: vec!["p-1".to_string()],
            columns: columns.to_vec(),
            are_deleted: false,
        };
        versions.rows_written(written).await;
        for (kind, before) in KINDS.into_iter().zip(before) {
            let goes_by_it = matches!(
                kind,
                TelemetryConfigKind::LogScrubRules | TelemetryConfigKind::TraceScrubRules
            );
            let is_read_again = versions.project_version(kind, "p-1").await != before;
            assert_eq!(
                is_read_again,
                names_it && goes_by_it,
                "{kind:?} {columns:?}"
            );
        }
    }
    Ok(())
}

/// Telemetry finds the service or other resource it is filed under by its name (#20399). One that is
/// deleted or renamed begins another generation of its project's names, on every server; one that is
/// added, or changed otherwise, does not.
#[tokio::test]
async fn a_deleted_or_renamed_resource_begins_a_generation_of_names() -> TestResult {
    let (valkey, clock) = (TestValkey::new(), ManualClock::new());
    let here = versions_on(&valkey, &clock);
    let elsewhere = versions_on(&valkey, &clock);
    for (table, name) in [
        ("Service", "name"),
        ("Service", "telemetryServiceName"),
        ("Host", "hostIdentifier"),
        ("KubernetesCluster", "clusterIdentifier"),
        ("CloudResource", "resourceIdentifier"),
        ("IoTFleet", "name"),
    ] {
        let written = |project_ids: &[&str], columns: &[&'static str], are_deleted| RowsWritten {
            table_name: table,
            project_ids: project_ids.iter().map(ToString::to_string).collect(),
            columns: columns.to_vec(),
            are_deleted,
        };
        let mut before = here.names_generation(table, "p-1").await;
        let unnamed: [&[&'static str]; 2] = [&[], &["lastSeenAt", "description"]];
        for unnamed in unnamed {
            here.rows_written(written(&["P-1"], unnamed, false)).await;
            assert_eq!(here.names_generation(table, "p-1").await, before, "{table}");
        }
        let of_another = here.names_generation(table, "p-2").await;
        let renamed = written(&["P-1"], &["lastSeenAt", name], false);
        let deleted = written(&["P-1"], &[], true);
        for write in [renamed, deleted] {
            here.rows_written(write).await;
            let now = here.names_generation(table, "p-1").await;
            assert_ne!(now, before, "{table}");
            clock.advance(Duration::from_secs(60));
            assert_eq!(elsewhere.names_generation(table, "p-1").await, now);
            before = now;
        }
        assert_eq!(here.names_generation(table, "p-2").await, of_another);

        // Deleted in projects nobody named: every project's.
        here.rows_written(written(&[], &[], true)).await;
        assert_ne!(here.names_generation(table, "p-1").await, before);
        assert_ne!(here.names_generation(table, "p-2").await, of_another);
    }

    // While Valkey does not answer, what is remembered stays good, and what is deleted on this
    // server still counts here.
    let before = here.names_generation("Host", "p-1").await;
    valkey.refuse_reads_of(Some(GENERATION_KEYS));
    valkey.refuse_writes(true);
    clock.advance(Duration::from_secs(60));
    assert_eq!(here.names_generation("Host", "p-1").await, before);
    let deleted = RowsWritten {
        table_name: "Host",
        project_ids: vec!["p-1".to_string()],
        columns: Vec::new(),
        are_deleted: true,
    };
    here.rows_written(deleted).await;
    assert_ne!(here.names_generation("Host", "p-1").await, before);
    Ok(())
}

/// The names between double quotes in `source` that are OneUptime's tables, comments left out.
fn tables_named_in(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| line.split('"'))
        .filter(|text| find_table(text).is_some())
        .collect()
}

/// A table ingest reads a project's configuration from is kept for ten minutes unless a write
/// of it is announced: one read without an announcement would work ten minutes late.
#[test]
fn every_table_ingest_keeps_configuration_of_is_announced() -> TestResult {
    // Read again after a time of their own, whatever is written to them.
    const READ_BY_THE_CLOCK: [&str; 3] = ["GlobalConfig", "Project", "SecurityLogSource"];

    let versions = Arc::new(TelemetryConfigVersions::new(None, None, ManualClock::new()));
    let mut registry = PgHookRegistry::new();
    announce_writes(&mut registry, &versions)?;
    let is_announced = |table: &str| registry.told_of_writes(table).is_some();
    for table in KINDS.iter().flat_map(|kind| kind.tables()) {
        assert!(find_table(table).is_some(), "{table} is no table");
        assert!(is_announced(table), "{table} is not announced");
    }

    let mut readers = 0;
    let mut folders = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src"
    ))];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let source = std::fs::read_to_string(&path)?;
            // What keeps a project's configuration for as long as nothing says it changed.
            if !source.contains("PipelineCache::new(") && !source.contains("ProjectSet::new(") {
                continue;
            }
            readers += 1;
            for table in tables_named_in(&source) {
                assert!(
                    is_announced(table) || READ_BY_THE_CLOCK.contains(&table),
                    "{} reads {table}, whose writes are not announced: name it in TelemetryConfigKind::tables",
                    path.display()
                );
            }
        }
    }
    // The pipelines', filters', rules' and prices' reader, the scrub rules' and the sets'.
    assert!(readers >= 3, "{readers} readers of configuration found");
    Ok(())
}
