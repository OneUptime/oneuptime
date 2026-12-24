//! What a batch's project says about attributing it (Node's
//! `TelemetryIngestAttributionSettings`), remembered by the process:
//!
//! - whether it publishes its usage as metrics
//!   (`Project.publishTelemetryUsageMetrics`);
//! - its team and label budgets, and the resources each one counts: every
//!   service, host, cluster or other resource telemetry is filed under that
//!   the team owns, or that carries the label.
//!
//! Who owns a resource, and what it is labelled, is read from the tables the
//! telemetry read scope reads them from, every read held to the project.
//!
//! Most projects use neither, so a batch of one that does not costs two
//! lookups in sets of every project that does, each read with one query a
//! minute. What was read last is served while the next read runs, and is
//! kept when that read fails, tried again a few seconds later; only the
//! first read is waited for, once for every batch that asks meanwhile.
//!
//! A project whose budgets or usage metrics setting were just saved on this
//! server is forgotten ([`AttributionSettings::forget_project`]): its next
//! batch waits for a read, and a read that started before the save stores
//! nothing, so the change applies at once here and within a minute on every
//! other server.

use crate::auth::BudgetSignal;
use crate::ttl_cache::{CacheClock, TtlCache};
use ou_db_pg::{OwnerTableEntry, OwnerTableRegistry};
use parking_lot::Mutex;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long what was read is served before it is read again
/// (`TELEMETRY_INGEST_ATTRIBUTION_SETTINGS_TTL_MS`).
pub const ATTRIBUTION_SETTINGS_TTL: Duration = Duration::from_secs(60);
/// How long until a read that failed is tried again (`FAILED_READ_TTL_MS`).
const FAILED_READ_TTL: Duration = Duration::from_secs(10);
/// How long a project's budgets are kept with no batch of it (`PROJECT_KEPT_MS`).
const PROJECT_KEPT: Duration = Duration::from_secs(60 * 60);
const PROJECT_CACHE_MAX_ENTRIES: usize = 10_000;

/// The signals a team or a label may have a budget of
/// (`TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS`), with its column.
const TEAM_LABEL_BUDGET_COLUMNS: [(BudgetSignal, &str); 4] = [
    (BudgetSignal::Logs, "logsDailyIngestionBudgetInGB"),
    (BudgetSignal::Traces, "tracesDailyIngestionBudgetInGB"),
    (BudgetSignal::Metrics, "metricsDailyIngestionBudgetInGB"),
    (BudgetSignal::Profiles, "profilesDailyIngestionBudgetInGB"),
];

/// Whether a team or a label may have a budget of `signal`
/// (`isTelemetryIngestionTeamLabelBudgetSignal`).
pub fn is_team_label_budget_signal(signal: BudgetSignal) -> bool {
    TEAM_LABEL_BUDGET_COLUMNS
        .iter()
        .any(|(budgeted, _)| *budgeted == signal)
}

/// Whose budget a team or label budget is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OwnerScope {
    /// A team's: it counts what the team owns.
    Team,
    /// A label's: it counts what carries the label.
    Label,
}

impl OwnerScope {
    /// As the counters' keys spell it.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Team => "team",
            Self::Label => "label",
        }
    }
}

/// A team's or a label's budget (`TelemetryIngestTeamLabelBudget`).
#[derive(Debug, Clone, PartialEq)]
pub struct TeamLabelBudget {
    /// Whose it is.
    pub scope: OwnerScope,
    /// The team's or the label's id.
    pub scope_id: Uuid,
    /// Its daily budgets, in GiB, by signal.
    pub daily_gb: HashMap<BudgetSignal, f64>,
}

/// A project's team and label budgets, and the resources each counts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectTeamLabelBudgets {
    /// The budgets with a daily budget set.
    pub budgets: Vec<TeamLabelBudget>,
    /// A resource's budgets, as indexes into `budgets`, by its id.
    pub by_resource: HashMap<Uuid, Vec<usize>>,
}

/// What attributing a project's batches takes (`TelemetryIngestAttributionConfig`).
#[derive(Debug, Clone)]
pub struct AttributionConfig {
    /// Whether each resource's usage is counted for its metrics.
    pub publishes_usage_metrics: bool,
    /// The team and label budgets, and the resources each counts.
    pub team_label: Arc<ProjectTeamLabelBudgets>,
}

/// A value served while it is read again.
#[derive(Debug)]
struct Remembered<T> {
    value: Arc<T>,
    read_again_at: Instant,
    // Saved on this server since it was read: the next batch waits for a
    // read, and the value is kept only should that read fail (`isForgotten`).
    is_forgotten: bool,
}

// Not derived: the value is shared, so it need not be `Clone` itself.
impl<T> Clone for Remembered<T> {
    fn clone(&self) -> Self {
        Self {
            value: Arc::clone(&self.value),
            read_again_at: self.read_again_at,
            is_forgotten: self.is_forgotten,
        }
    }
}

/// A read every batch shares: the first is waited for, the next ones run
/// behind it.
#[derive(Debug)]
struct SharedRead<T> {
    remembered: Mutex<Option<Remembered<T>>>,
    // Held by the read in flight, so there is one.
    reading: tokio::sync::Mutex<()>,
    // Moved on, under `remembered`'s lock, each time what was read is
    // forgotten: a read that started before stores nothing.
    generation: AtomicU64,
}

impl<T> Default for SharedRead<T> {
    fn default() -> Self {
        Self {
            remembered: Mutex::new(None),
            reading: tokio::sync::Mutex::new(()),
            generation: AtomicU64::new(0),
        }
    }
}

impl<T: Default + Send + Sync + 'static> SharedRead<T> {
    fn last(&self) -> Option<Remembered<T>> {
        self.remembered.lock().clone()
    }

    /// What was last read and not forgotten since.
    fn current(&self) -> Option<Remembered<T>> {
        self.last().filter(|last| !last.is_forgotten)
    }

    /// What was read last, read again behind the caller when it is due; the
    /// first read, and the first after it was forgotten, is waited for.
    async fn get<F>(
        self: &Arc<Self>,
        clock: &Arc<dyn CacheClock>,
        what: &'static str,
        read: impl FnOnce() -> F + Send + 'static,
    ) -> Arc<T>
    where
        F: Future<Output = Result<T, sqlx::Error>> + Send + 'static,
    {
        if let Some(last) = self.current() {
            if clock.now() >= last.read_again_at {
                let shared = Arc::clone(self);
                let clock = Arc::clone(clock);
                // One read at a time: whoever finds one running leaves it to it.
                ou_runtime::requests::spawn(async move {
                    if let Ok(_reading) = shared.reading.try_lock() {
                        let generation = shared.generation.load(Ordering::SeqCst);
                        shared.store(&clock, what, generation, read().await);
                    }
                });
            }
            return last.value;
        }
        let _reading = self.reading.lock().await;
        if let Some(read_meanwhile) = self.current() {
            return read_meanwhile.value;
        }
        let generation = self.generation.load(Ordering::SeqCst);
        self.store(clock, what, generation, read().await)
    }

    /// Keeps what a read found, or what was read before it when it failed;
    /// a read that started before what was read was forgotten (`generation`
    /// moved on) keeps nothing, and only answers the batch that waited for it.
    fn store(
        &self,
        clock: &Arc<dyn CacheClock>,
        what: &'static str,
        generation: u64,
        read: Result<T, sqlx::Error>,
    ) -> Arc<T> {
        let (value, ttl) = match read {
            Ok(value) => (Arc::new(value), ATTRIBUTION_SETTINGS_TTL),
            Err(error) => {
                // Once per failed read, which is at most one every ten seconds.
                tracing::warn!(
                    %error,
                    "TelemetryIngestAttributionSettings: could not read {what}; telemetry keeps arriving as it was attributed before"
                );
                (
                    self.last().map(|last| last.value).unwrap_or_default(),
                    FAILED_READ_TTL,
                )
            }
        };
        let mut remembered = self.remembered.lock();
        if self.generation.load(Ordering::SeqCst) == generation {
            *remembered = Some(Remembered {
                value: Arc::clone(&value),
                read_again_at: clock.now() + ttl,
                is_forgotten: false,
            });
        }
        value
    }

    /// What was read was saved anew on this server: the next batch waits for
    /// a read, a read already running stores nothing, and what was read last
    /// stays should that read fail (`forgetProject`).
    fn forget(&self) {
        let mut remembered = self.remembered.lock();
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(last) = remembered.as_mut() {
            last.is_forgotten = true;
        }
    }

    /// Drops what was read, and any read running.
    fn clear(&self) {
        let mut remembered = self.remembered.lock();
        self.generation.fetch_add(1, Ordering::SeqCst);
        *remembered = None;
    }
}

/// Which projects' batches are attributed, and how
/// (`TelemetryIngestAttributionSettings`).
pub struct AttributionSettings {
    pool: PgPool,
    clock: Arc<dyn CacheClock>,
    usage_projects: Arc<SharedRead<HashSet<Uuid>>>,
    budget_projects: Arc<SharedRead<HashSet<Uuid>>>,
    projects: Mutex<TtlCache<Arc<SharedRead<ProjectTeamLabelBudgets>>>>,
}

impl std::fmt::Debug for AttributionSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttributionSettings")
            .finish_non_exhaustive()
    }
}

impl AttributionSettings {
    /// Settings read from `pool`, remembered by `clock`.
    pub fn new(pool: PgPool, clock: Arc<dyn CacheClock>) -> Self {
        Self {
            pool,
            clock,
            usage_projects: Arc::default(),
            budget_projects: Arc::default(),
            projects: Mutex::new(TtlCache::new(PROJECT_CACHE_MAX_ENTRIES)),
        }
    }

    /// Forgets everything read, so the next batch waits for a read
    /// (`clearCaches`, for tests).
    pub fn forget(&self) {
        self.usage_projects.clear();
        self.budget_projects.clear();
        self.projects.lock().clear();
    }

    /// Forgets what is remembered of `project_id`, whose team or label
    /// budgets, its own budgets or its usage metrics setting were just saved
    /// on this server (`forgetProject`): its next batch waits for a read, a
    /// read already running stores nothing, and what was read last stays
    /// should that read fail. Every other server reads it within a minute.
    pub fn forget_project(&self, project_id: Uuid) {
        let project = self
            .projects
            .lock()
            .get(&project_id.to_string(), self.clock.now());
        if let Some(project) = project {
            project.forget();
        }
        self.usage_projects.forget();
        self.budget_projects.forget();
    }

    /// The projects that publish their usage as metrics
    /// (`getUsageMetricProjects`).
    pub async fn usage_metric_projects(&self) -> Arc<HashSet<Uuid>> {
        let pool = self.pool.clone();
        self.usage_projects
            .get(
                &self.clock,
                "which projects publish their telemetry usage as metrics",
                move || async move { read_usage_metric_projects(&pool).await },
            )
            .await
    }

    /// The projects with a team or a label budget
    /// (`getTeamLabelBudgetProjects`).
    async fn team_label_budget_projects(&self) -> Arc<HashSet<Uuid>> {
        let pool = self.pool.clone();
        self.budget_projects
            .get(
                &self.clock,
                "which projects have team or label budgets",
                move || async move {
                    Ok(sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT DISTINCT "projectId" FROM "TelemetryIngestionTeamLabelBudget" WHERE "deletedAt" IS NULL"#,
                    )
                    .fetch_all(&pool)
                    .await?
                    .into_iter()
                    .collect())
                },
            )
            .await
    }

    /// How a project's batches are attributed, or none when nothing of it
    /// asks for it (`getProjectConfig`).
    pub async fn project_config(&self, project_id: Uuid) -> Option<AttributionConfig> {
        let (usage_projects, budget_projects) = tokio::join!(
            self.usage_metric_projects(),
            self.team_label_budget_projects(),
        );
        let publishes_usage_metrics = usage_projects.contains(&project_id);
        let team_label = if budget_projects.contains(&project_id) {
            self.project_budgets(project_id).await
        } else {
            Arc::default()
        };
        (publishes_usage_metrics || !team_label.budgets.is_empty()).then_some(AttributionConfig {
            publishes_usage_metrics,
            team_label,
        })
    }

    async fn project_budgets(&self, project_id: Uuid) -> Arc<ProjectTeamLabelBudgets> {
        let key = project_id.to_string();
        let shared = {
            let now = self.clock.now();
            let mut projects = self.projects.lock();
            let shared = projects.get(&key, now).unwrap_or_default();
            projects.set(&key, Arc::clone(&shared), PROJECT_KEPT, now);
            shared
        };
        let pool = self.pool.clone();
        shared
            .get(
                &self.clock,
                "a project's team and label budgets",
                move || async move { read_project_budgets(&pool, project_id).await },
            )
            .await
    }
}

/// The projects that publish their usage as metrics, read now.
pub async fn read_usage_metric_projects(pool: &PgPool) -> Result<HashSet<Uuid>, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "Project" WHERE "publishTelemetryUsageMetrics" = TRUE AND "deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect())
}

/// The kinds of resource telemetry is filed under (`getTelemetryOwnerKinds`).
fn telemetry_owner_kinds() -> impl Iterator<Item = &'static OwnerTableEntry> {
    OwnerTableRegistry::ALL
        .iter()
        .filter(|kind| kind.can_own_telemetry)
}

/// A project's team and label budgets, and the resources each counts
/// (`readProjectBudgets`).
pub async fn read_project_budgets(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<ProjectTeamLabelBudgets, sqlx::Error> {
    let columns = TEAM_LABEL_BUDGET_COLUMNS
        .iter()
        .map(|(_, column)| format!(r#""{column}"::float8 AS "{column}""#))
        .collect::<Vec<_>>()
        .join(", ");
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "teamId", "labelId", {columns} FROM "TelemetryIngestionTeamLabelBudget" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "_id""#
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut budgets: Vec<TeamLabelBudget> = Vec::new();
    for row in rows {
        let mut daily_gb = HashMap::new();
        for (signal, column) in TEAM_LABEL_BUDGET_COLUMNS {
            let gb: Option<f64> = row.try_get(column)?;
            if let Some(gb) = gb.filter(|gb| gb.is_finite() && *gb >= 0.0) {
                daily_gb.insert(signal, gb);
            }
        }
        let team_id: Option<Uuid> = row.try_get("teamId")?;
        let label_id: Option<Uuid> = row.try_get("labelId")?;
        let owner = team_id
            .map(|id| (OwnerScope::Team, id))
            .or_else(|| label_id.map(|id| (OwnerScope::Label, id)));
        if let (Some((scope, scope_id)), false) = (owner, daily_gb.is_empty()) {
            budgets.push(TeamLabelBudget {
                scope,
                scope_id,
                daily_gb,
            });
        }
    }

    let mut by_resource: HashMap<Uuid, Vec<usize>> = HashMap::new();
    for (scope, counted) in [
        (OwnerScope::Team, owned_resources_sql()),
        (OwnerScope::Label, labelled_resources_sql()),
    ] {
        let indexes: HashMap<Uuid, usize> = budgets
            .iter()
            .enumerate()
            .filter(|(_, budget)| budget.scope == scope)
            .map(|(index, budget)| (budget.scope_id, index))
            .collect();
        if indexes.is_empty() {
            continue;
        }
        let resources: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(counted))
            .bind(project_id)
            .bind(indexes.keys().copied().collect::<Vec<_>>())
            .fetch_all(pool)
            .await?;
        for (resource_id, owner_id) in resources {
            if let Some(index) = indexes.get(&owner_id) {
                let counted_in = by_resource.entry(resource_id).or_default();
                if !counted_in.contains(index) {
                    counted_in.push(*index);
                }
            }
        }
    }
    for counted_in in by_resource.values_mut() {
        counted_in.sort_unstable();
    }
    Ok(ProjectTeamLabelBudgets {
        budgets,
        by_resource,
    })
}

/// Every resource `$2`'s teams own in project `$1`, with the team: one read
/// for every kind.
fn owned_resources_sql() -> String {
    telemetry_owner_kinds()
        .map(|kind| {
            format!(
                r#"SELECT "{fk}" AS "resourceId", "teamId" AS "ownerId" FROM "{teams}" WHERE "projectId" = $1 AND "teamId" = ANY($2) AND "deletedAt" IS NULL"#,
                fk = kind.fk_column,
                teams = kind.owner_team_table,
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ")
}

/// Every resource of project `$1` that carries one of `$2`'s labels, with
/// the label: a kind's labels are kept in `<Kind>Label`, whose rows name the
/// resource by the column its owner tables name it by. A deleted label is on
/// nothing.
fn labelled_resources_sql() -> String {
    telemetry_owner_kinds()
        .map(|kind| {
            format!(
                r#"SELECT r."_id" AS "resourceId", l."_id" AS "ownerId" FROM "{table}" r JOIN "{table}Label" j ON j."{fk}" = r."_id" JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND l."_id" = ANY($2)"#,
                table = kind.table_name,
                fk = kind.fk_column,
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ttl_cache::ManualClock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn settled(shared: &Arc<SharedRead<usize>>) {
        // The read behind a caller is spawned: let it run.
        for _ in 0..50 {
            tokio::task::yield_now().await;
            if shared.reading.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        }
    }

    #[tokio::test]
    async fn a_read_is_waited_for_once_then_served_while_the_next_one_runs() {
        let manual = ManualClock::new();
        let clock: Arc<dyn CacheClock> = manual.clone();
        let shared: Arc<SharedRead<usize>> = Arc::default();
        let reads = Arc::new(AtomicUsize::new(0));
        let read = || {
            let reads = Arc::clone(&reads);
            move || async move { Ok(reads.fetch_add(1, Ordering::SeqCst) + 1) }
        };

        let (first, second) = tokio::join!(
            shared.get(&clock, "numbers", read()),
            shared.get(&clock, "numbers", read()),
        );
        assert_eq!((*first, *second), (1, 1));
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        manual.advance(ATTRIBUTION_SETTINGS_TTL);
        // Due again: this batch is served what was read last...
        assert_eq!(*shared.get(&clock, "numbers", read()).await, 1);
        settled(&shared).await;
        // ...and the next one what was read behind it.
        assert_eq!(*shared.get(&clock, "numbers", read()).await, 2);
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_failed_read_keeps_what_was_read_and_is_tried_again_soon() {
        let manual = ManualClock::new();
        let clock: Arc<dyn CacheClock> = manual.clone();
        let shared: Arc<SharedRead<usize>> = Arc::default();
        let fails = || move || async move { Err(sqlx::Error::PoolClosed) };

        // Nothing was ever read: nothing is known, and it is asked again soon.
        assert_eq!(*shared.get(&clock, "numbers", fails()).await, 0);
        manual.advance(FAILED_READ_TTL);
        assert_eq!(*shared.get(&clock, "numbers", || async { Ok(7) }).await, 0);
        settled(&shared).await;
        assert_eq!(*shared.get(&clock, "numbers", fails()).await, 7);

        manual.advance(ATTRIBUTION_SETTINGS_TTL);
        assert_eq!(*shared.get(&clock, "numbers", fails()).await, 7);
        settled(&shared).await;
        assert_eq!(*shared.get(&clock, "numbers", fails()).await, 7);

        shared.forget();
        assert_eq!(*shared.get(&clock, "numbers", || async { Ok(9) }).await, 9);
    }

    #[tokio::test]
    async fn what_is_saved_here_is_read_at_once_and_a_read_begun_before_keeps_nothing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let clock: Arc<dyn CacheClock> = ManualClock::new();
        let shared: Arc<SharedRead<usize>> = Arc::default();
        assert_eq!(*shared.get(&clock, "numbers", || async { Ok(1) }).await, 1);

        // Saved on this server: the next batch waits for a read, which is kept.
        shared.forget();
        assert_eq!(*shared.get(&clock, "numbers", || async { Ok(2) }).await, 2);
        assert_eq!(*shared.get(&clock, "numbers", || async { Ok(3) }).await, 2);

        // Saved again while a read runs: that read answers the batch waiting for
        // it and keeps nothing, so the next batch reads again.
        shared.forget();
        let (started, has_started) = tokio::sync::oneshot::channel::<()>();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let waiting = tokio::spawn({
            let (shared, clock) = (Arc::clone(&shared), Arc::clone(&clock));
            async move {
                shared
                    .get(&clock, "numbers", move || async move {
                        let _ = started.send(());
                        let _ = released.await;
                        Ok(4)
                    })
                    .await
            }
        });
        has_started.await?;
        shared.forget();
        let _ = release.send(());
        assert_eq!(*waiting.await?, 4);
        assert_eq!(*shared.get(&clock, "numbers", || async { Ok(5) }).await, 5);

        // A read after a save that fails keeps what was read last.
        shared.forget();
        let fails = || async { Err(sqlx::Error::PoolClosed) };
        assert_eq!(*shared.get(&clock, "numbers", fails).await, 5);
        Ok(())
    }

    #[test]
    fn every_kind_telemetry_is_filed_under_is_read_by_team_and_by_label() {
        let owned = owned_resources_sql();
        let labelled = labelled_resources_sql();
        for kind in [
            "Service",
            "Host",
            "KubernetesCluster",
            "IoTFleet",
            "DatabaseServer",
        ] {
            assert!(
                owned.contains(&format!(r#"FROM "{kind}OwnerTeam""#)),
                "{kind}: {owned}"
            );
            assert!(
                labelled.contains(&format!(r#"JOIN "{kind}Label""#)),
                "{kind}: {labelled}"
            );
        }
        assert!(!owned.contains(r#""IncidentOwnerTeam""#));
    }
}
