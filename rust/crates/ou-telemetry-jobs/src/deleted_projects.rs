//! What is kept of projects that were deleted: `HardDelete:DeleteTelemetryOfDeletedProjects`
//! (#18676).
//!
//! A project's delete takes its records in PostgreSQL along at once. Its logs, traces, metrics
//! and everything else ClickHouse has of it, and its files in the blob store, are deleted here,
//! within a day.
//!
//! PostgreSQL writes every deleted project down in the delete's own transaction
//! (`ou_deleted_projects`, by a trigger on "Project"), and only what is written down there is
//! looked for: a PostgreSQL that does not know a project, a new one or an older backup, is no
//! reason to delete its telemetry. Right before each deletion it is asked again whether the
//! project is gone.
//!
//! A run looks for all projects that are due together, in one table after the other and in one
//! partition of it after the other, and waits for ClickHouse before it goes on, so a large
//! project is not in the way of the others. Where little of other projects lies beside its rows,
//! the partition is written anew without them. Where much does, they are only marked as
//! deleted, which is far less work: no read finds them from then on, and they leave the disk as
//! ClickHouse merges its parts, or with the partition when its retention is over.
//!
//! What a run does not come to is left to the next one, an hour later. A project of which
//! nothing was found is looked for again until 30 days after its deletion, for what was still
//! on its way then.

use crate::rum::erasure::{build_erasure_clickhouse_clients, clickhouse_cluster_name};
use async_trait::async_trait;
use ou_blob::BlobStore;
use ou_db_ch::{
    quote_clickhouse_string, ChParamType, ClickHouseClient, ClickHouseError, QuerySettings,
    RowDeletionStatements, SettingValue, Statement, TimeoutOverflowMode,
};
use ou_runtime::job_places::WaitsOutside;
use ou_schema_ir::ch_tables;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{CronRunReport, JobDeadline};
use ou_workers::executors::support::delete_blobs_strictly_under_prefix;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The job's name in the catalog.
pub const DELETE_TELEMETRY_OF_DELETED_PROJECTS: &str =
    "HardDelete:DeleteTelemetryOfDeletedProjects";

/// How long a run begins new work. The job has time beyond it for the partition it is at.
pub const RUN_BUDGET: Duration = Duration::from_secs(40 * 60);

/// What the blob store keeps of a project lies under these, each followed by the project's ID.
/// Source maps are kept in PostgreSQL alone since #19195; what was copied there before goes too.
const BLOB_PREFIXES: [&str; 2] = ["session-replay", "source-maps"];

/// How long a run waits for changes of a table ClickHouse was asked for before, by an earlier
/// run or by somebody else. A table that is busy for longer is left to the next run.
const EARLIER_CHANGES_WAIT: Duration = Duration::from_secs(60);

/// The first pause between two looks at whether ClickHouse is done, and the longest.
const FIRST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(5);

/// How many projects a line of the log names.
const PROJECTS_NAMED: usize = 20;

/// How the job goes about it.
#[derive(Debug, Clone)]
pub struct CleanupOptions {
    /// The tables it looks in.
    pub tables: Vec<&'static str>,
    /// How long after its deletion a project's telemetry is left as it is: what was sent before
    /// is stored by then, and a backup of PostgreSQL that is put back after a mistake finds it.
    pub left_alone: Duration,
    /// How long after nothing was found of a project it is looked for again.
    pub looked_for_again: Duration,
    /// Until how long after its deletion a project is looked for.
    pub looked_for: Duration,
    /// Up to how many bytes of other projects a deletion writes anew.
    pub written_anew: u64,
    /// How long a run begins new work.
    pub run_budget: Duration,
    /// How long a run waits until ClickHouse is done with one partition.
    pub partition_wait: Duration,
    /// How many projects are looked for together.
    pub projects_together: i64,
}

impl Default for CleanupOptions {
    fn default() -> Self {
        const HOUR: Duration = Duration::from_secs(60 * 60);
        Self {
            tables: tables_with_a_project(),
            left_alone: HOUR * 12,
            looked_for_again: HOUR * 6,
            looked_for: HOUR * 24 * 30,
            written_anew: 1 << 30,
            run_budget: RUN_BUDGET,
            partition_wait: Duration::from_secs(10 * 60),
            projects_together: 1_000,
        }
    }
}

/// Every ClickHouse table whose rows belong to a project.
pub fn tables_with_a_project() -> Vec<&'static str> {
    ch_tables()
        .iter()
        .filter(|table| table.find_column("projectId").is_some())
        .map(|table| table.table_name)
        .collect()
}

/// Puts the job on the worker's executors, reading and writing through `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        DELETE_TELEMETRY_OF_DELETED_PROJECTS,
        Arc::new(TelemetryOfDeletedProjects::new(deps.clone())),
    );
}

/// Runs [`DELETE_TELEMETRY_OF_DELETED_PROJECTS`] as the worker runs it.
#[derive(Debug)]
pub struct TelemetryOfDeletedProjects {
    deps: ExecutorDeps,
    options: CleanupOptions,
}

impl TelemetryOfDeletedProjects {
    /// The job, over the worker's stores.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self {
            deps,
            options: CleanupOptions::default(),
        }
    }

    /// The same job, going about it as `options` say.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_options(mut self, options: CleanupOptions) -> Self {
        self.options = options;
        self
    }
}

#[async_trait]
impl DomainJobExecutor for TelemetryOfDeletedProjects {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline_or_shutdown();
        let mut cleanup = Cleanup::default();
        let ended = clean_up(
            &self.deps,
            &self.options,
            &deadline,
            &ctx.report,
            &mut cleanup,
        )
        .await;
        let summary = format!("{DELETE_TELEMETRY_OF_DELETED_PROJECTS}: {cleanup}");
        // A run that broke off says too what is gone.
        if cleanup.has_deleted() {
            tracing::info!("{summary}");
        }
        ended.map_err(|error: String| {
            HandlerError::Failed(format!("{DELETE_TELEMETRY_OF_DELETED_PROJECTS}: {error}"))
        })?;
        Ok(JobExecutionResult {
            records_processed: cleanup.rows.values().sum(),
            summary,
        })
    }
}

/// What a run did.
#[derive(Debug, Default)]
struct Cleanup {
    /// The projects it looked for.
    projects: usize,
    /// Those of them nothing is left of, as this run was the first to find.
    finished: usize,
    /// The rows it deleted, by table.
    rows: BTreeMap<&'static str, u64>,
    /// The files it deleted.
    files: u64,
    /// Whether its time was up before it was through.
    is_cut_off: bool,
}

impl Cleanup {
    fn has_deleted(&self) -> bool {
        !self.rows.is_empty() || self.files > 0
    }
}

impl fmt::Display for Cleanup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.projects == 0 {
            return f.write_str("no deleted project to look for");
        }
        let mut deleted: Vec<String> = self
            .rows
            .iter()
            .map(|(table, rows)| format!("{rows} row(s) of {table}"))
            .collect();
        if self.files > 0 {
            deleted.push(format!("{} file(s)", self.files));
        }
        let mut said = Vec::new();
        if self.has_deleted() {
            said.push(format!("deleted {}", deleted.join(", ")));
        } else if !self.is_cut_off {
            said.push("there was nothing to delete".to_string());
        }
        if self.finished > 0 {
            said.push(format!("nothing is left of {}", self.finished));
        }
        if self.is_cut_off {
            said.push("the time was up, the next run goes on with the rest".to_string());
        }
        let projects = self.projects;
        write!(
            f,
            "looked for {projects} deleted project(s): {}",
            said.join("; ")
        )
    }
}

/// Why a step was not done.
#[derive(Debug)]
enum Trouble {
    /// PostgreSQL or ClickHouse does not answer: the run ends here.
    Everywhere(String),
    /// It is this table, or the blob store: the run goes on with the others.
    Here(String),
}

impl From<sqlx::Error> for Trouble {
    fn from(error: sqlx::Error) -> Self {
        Self::Everywhere(error.to_string())
    }
}

impl From<ClickHouseError> for Trouble {
    fn from(error: ClickHouseError) -> Self {
        match error {
            ClickHouseError::Away(_) => Self::Everywhere(error.to_string()),
            _ => Self::Here(error.to_string()),
        }
    }
}

/// The rows of each project in each partition of a table.
type RowsByPartition = BTreeMap<String, BTreeMap<Uuid, u64>>;

/// How much one partition holds, of all projects.
#[derive(Debug, Clone, Copy, Default)]
struct PartitionSize {
    rows: u64,
    bytes: u64,
}

impl PartitionSize {
    /// About how many of its bytes are not of the `rows` that are to be deleted.
    fn bytes_beside(self, rows: u64) -> u64 {
        let others = u128::from(self.rows.saturating_sub(rows));
        let bytes = u128::from(self.bytes) * others / u128::from(self.rows.max(1));
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }
}

/// One run: looks for the projects that are due until none is left or its time is up, and counts
/// what it does in `cleanup`.
async fn clean_up(
    deps: &ExecutorDeps,
    options: &CleanupOptions,
    deadline: &JobDeadline,
    report: &CronRunReport,
    cleanup: &mut Cleanup,
) -> Result<(), String> {
    let started = Instant::now();
    let mut looked_for: Vec<Uuid> = Vec::new();
    let mut projects = due_projects(&deps.pool, options, &looked_for).await?;
    if projects.is_empty() {
        return Ok(());
    }
    let base = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not configured")?;
    let (_, clickhouse, _) = build_erasure_clickhouse_clients(base, &deps.env)?;
    let run = Run {
        pool: &deps.pool,
        clickhouse,
        cluster: clickhouse_cluster_name(&deps.env)?,
        blob_store: deps.effective_blob_store()?,
        options,
        deadline,
        started,
    };
    while !projects.is_empty() {
        cleanup.projects += projects.len();
        if !run.look_for(&projects, cleanup, report).await? {
            cleanup.is_cut_off = true;
            break;
        }
        looked_for.append(&mut projects);
        projects = due_projects(&deps.pool, options, &looked_for).await?;
    }
    Ok(())
}

/// The next projects to look for: those deleted a while ago that may still have something, and
/// those of which nothing was found a while ago. None of `looked_for`, which this run has done.
async fn due_projects(
    pool: &PgPool,
    options: &CleanupOptions,
    looked_for: &[Uuid],
) -> Result<Vec<Uuid>, String> {
    sqlx::query_scalar(
        r#"SELECT "project_id" FROM "ou_deleted_projects"
           WHERE NOT "project_id" = ANY($1)
             AND "project_id" <> '00000000-0000-0000-0000-000000000000'
             AND CASE WHEN "empty_at" IS NULL
                      THEN "deleted_at" <= now() - make_interval(secs => $2)
                      ELSE "empty_at" <= now() - make_interval(secs => $3) END
           ORDER BY "empty_at" NULLS FIRST, "deleted_at", "project_id"
           LIMIT $4"#,
    )
    .bind(looked_for)
    .bind(options.left_alone.as_secs_f64())
    .bind(options.looked_for_again.as_secs_f64())
    .bind(options.projects_together)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

/// A run's stores, and how far it may go.
struct Run<'a> {
    pool: &'a PgPool,
    /// Reads from the primary, and waits as long as a change on every server may take.
    clickhouse: ClickHouseClient,
    cluster: String,
    blob_store: Option<BlobStore>,
    options: &'a CleanupOptions,
    deadline: &'a JobDeadline,
    started: Instant,
}

impl Run<'_> {
    fn is_time_up(&self) -> bool {
        self.started.elapsed() >= self.options.run_budget || self.deadline.has_passed()
    }

    /// Looks for `projects` everywhere and deletes what there is. Whether it came through before
    /// its time was up.
    async fn look_for(
        &self,
        projects: &[Uuid],
        cleanup: &mut Cleanup,
        report: &CronRunReport,
    ) -> Result<bool, String> {
        let mut found: BTreeSet<Uuid> = BTreeSet::new();
        let mut first_error = None;
        let mut done = 0;
        let mut failed = 0;
        let mut is_through = true;
        for &table in &self.options.tables {
            match self.clear_table(table, projects, &mut found, cleanup).await {
                Ok(true) => done += 1,
                Ok(false) => {
                    is_through = false;
                    break;
                }
                Err(Trouble::Everywhere(error)) => return Err(error),
                Err(Trouble::Here(error)) => {
                    tracing::error!("{DELETE_TELEMETRY_OF_DELETED_PROJECTS}: {table}: {error}");
                    failed += 1;
                    first_error.get_or_insert(format!("{table}: {error}"));
                }
            }
        }
        report.partial("tables", failed, done, first_error);
        if !is_through {
            return Ok(false);
        }
        match self.clear_blob_store(projects, &mut found, cleanup).await {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(Trouble::Everywhere(error)) => return Err(error),
            Err(Trouble::Here(error)) => {
                tracing::error!("{DELETE_TELEMETRY_OF_DELETED_PROJECTS}: {error}");
                report.failed(error);
                failed += 1;
            }
        }
        // A project is only written down as gone by a look that could look everywhere.
        if failed == 0 {
            let written = self.write_down(projects, &found).await;
            cleanup.finished += written.map_err(|error| error.to_string())?;
        }
        Ok(true)
    }

    /// Deletes the rows of `projects` from `table`, one partition after the other. Whether it
    /// came through before its time was up.
    async fn clear_table(
        &self,
        table: &'static str,
        projects: &[Uuid],
        found: &mut BTreeSet<Uuid>,
        cleanup: &mut Cleanup,
    ) -> Result<bool, Trouble> {
        if self.is_time_up() {
            return Ok(false);
        }
        let mut partitions = self.rows_by_partition(table, projects).await?;
        if partitions.is_empty() {
            return Ok(true);
        }
        found.extend(partitions.values().flat_map(BTreeMap::keys));
        if self.wait_for_changes(table, EARLIER_CHANGES_WAIT).await? {
            partitions = self.rows_by_partition(table, projects).await?;
        }
        let sizes = self.partition_sizes(table).await?;
        // The newest first: the oldest go soon, with the end of their retention.
        for (partition, held) in partitions.iter().rev() {
            if self.is_time_up() {
                return Ok(false);
            }
            let holders: Vec<Uuid> = held.keys().copied().collect();
            let gone = self.those_gone(&holders).await?;
            if gone.is_empty() {
                continue;
            }
            let rows: u64 = gone.iter().filter_map(|project| held.get(project)).sum();
            let beside = sizes
                .get(partition)
                .map_or(u64::MAX, |size| size.bytes_beside(rows));
            self.delete_rows(table, partition, &gone, beside).await?;
            self.wait_for_changes(table, self.options.partition_wait)
                .await?;
            *cleanup.rows.entry(table).or_default() += rows;
        }
        Ok(true)
    }

    /// Those of `projects` PostgreSQL does not have. One that is there again keeps everything,
    /// and is no longer written down as deleted.
    async fn those_gone(&self, projects: &[Uuid]) -> Result<Vec<Uuid>, sqlx::Error> {
        let back: Vec<Uuid> =
            sqlx::query_scalar(r#"SELECT "_id" FROM "Project" WHERE "_id" = ANY($1)"#)
                .bind(projects)
                .fetch_all(self.pool)
                .await?;
        if !back.is_empty() {
            tracing::warn!(
                "{DELETE_TELEMETRY_OF_DELETED_PROJECTS}: these projects are there again, so what is kept of them stays: {}",
                names(&back)
            );
            sqlx::query(r#"DELETE FROM "ou_deleted_projects" WHERE "project_id" = ANY($1)"#)
                .bind(&back)
                .execute(self.pool)
                .await?;
        }
        Ok(projects
            .iter()
            .filter(|project| !back.contains(project))
            .copied()
            .collect())
    }

    async fn rows_by_partition(
        &self,
        table: &str,
        projects: &[Uuid],
    ) -> Result<RowsByPartition, Trouble> {
        let mut read = Statement::from_sql(
            "SELECT _partition_id AS partition, projectId AS project, count() AS held FROM ",
        );
        read.push_identifier(self.clickhouse.database());
        read.push_sql(".");
        read.push_identifier(table);
        push_whose(&mut read, projects);
        read.push_sql(" GROUP BY partition, project");
        let mut partitions = RowsByPartition::new();
        for row in self.answers(&read, &read_settings()).await? {
            let project = Uuid::parse_str(text(&row, "project")?)
                .map_err(|error| Trouble::Here(format!("a project's ID: {error}")))?;
            let held = partitions
                .entry(text(&row, "partition")?.to_string())
                .or_default();
            *held.entry(project).or_default() += number(&row, "held")?;
        }
        Ok(partitions)
    }

    async fn partition_sizes(
        &self,
        table: &str,
    ) -> Result<BTreeMap<String, PartitionSize>, Trouble> {
        let mut read = Statement::from_sql(
            "SELECT partition_id AS partition, sum(rows) AS all_rows, \
             sum(bytes_on_disk) AS all_bytes FROM cluster(",
        );
        read.push_param(ChParamType::String, self.cluster.as_str());
        read.push_sql(", system.parts) WHERE active");
        self.push_whose_table(&mut read, table);
        read.push_sql(" GROUP BY partition");
        let answers = self.answers(&read, &read_settings()).await?;
        answers
            .iter()
            .map(|row| {
                let size = PartitionSize {
                    rows: number(row, "all_rows")?,
                    bytes: number(row, "all_bytes")?,
                };
                Ok((text(row, "partition")?.to_string(), size))
            })
            .collect()
    }

    /// Asks ClickHouse to delete the rows of `projects` from one partition, beside which about
    /// `beside` bytes of others lie. ClickHouse does it afterwards.
    async fn delete_rows(
        &self,
        table: &str,
        partition: &str,
        projects: &[Uuid],
        beside: u64,
    ) -> Result<(), Trouble> {
        let database = self.clickhouse.database();
        let storage = format!("{table}Local");
        let deletion = |verb: &str, what: &str| {
            let mut statement = Statement::from_sql(verb);
            statement.push_identifier(database);
            statement.push_sql(".");
            statement.push_identifier(&storage);
            statement.push_sql(&format!(" ON CLUSTER '{}'{what}", self.cluster));
            statement.push_sql(" IN PARTITION ID ");
            statement.push_sql(&quote_clickhouse_string(partition));
            push_whose(&mut statement, projects);
            statement
        };
        let written_anew = deletion("ALTER TABLE ", " DELETE");
        let settings = QuerySettings::default();
        if beside <= self.options.written_anew {
            self.clickhouse
                .execute_statement(&written_anew, &settings)
                .await?;
        } else {
            let statements = RowDeletionStatements {
                table: format!("{database}.{storage}"),
                lightweight: deletion("DELETE FROM ", ""),
                mutation: written_anew,
            };
            self.clickhouse
                .execute_row_deletion(&statements, &settings)
                .await?;
        }
        Ok(())
    }

    /// Waits until ClickHouse is through with every change of `table`'s rows it was asked for,
    /// for as long as `at_most`. Whether there was one.
    async fn wait_for_changes(&self, table: &str, at_most: Duration) -> Result<bool, Trouble> {
        let mut read = Statement::from_sql(
            "SELECT count() AS unfinished, \
             anyIf(latest_fail_reason, latest_fail_reason != '') AS reason \
             FROM clusterAllReplicas(",
        );
        read.push_param(ChParamType::String, self.cluster.as_str());
        read.push_sql(", system.mutations) WHERE is_done = 0 AND is_killed = 0");
        self.push_whose_table(&mut read, table);
        // A server that is away does them when it is back, and is not waited for.
        let settings =
            read_settings().with_additional("skip_unavailable_shards", SettingValue::Int(1));
        let started = Instant::now();
        let mut pause = FIRST_PAUSE;
        let mut waited = false;
        loop {
            let answers = self.answers(&read, &settings).await?;
            let row = answers.first().unwrap_or(&Value::Null);
            let unfinished = number(row, "unfinished")?;
            if unfinished == 0 {
                return Ok(waited);
            }
            if started.elapsed() >= at_most || self.deadline.has_passed() {
                let reason: String = text(row, "reason")?.chars().take(300).collect();
                let because = if reason.is_empty() { "" } else { ": " };
                return Err(Trouble::Here(format!(
                    "ClickHouse is not through with {unfinished} change(s) of its rows{because}{reason}"
                )));
            }
            waited = true;
            tokio::time::sleep(pause).outside().await;
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }

    /// Deletes the files of `projects` from the blob store, where there is one. Whether it came
    /// through before its time was up.
    async fn clear_blob_store(
        &self,
        projects: &[Uuid],
        found: &mut BTreeSet<Uuid>,
        cleanup: &mut Cleanup,
    ) -> Result<bool, Trouble> {
        let Some(blob_store) = &self.blob_store else {
            return Ok(true);
        };
        for project in projects {
            if self.is_time_up() {
                return Ok(false);
            }
            if self.those_gone(&[*project]).await?.is_empty() {
                continue;
            }
            for prefix in BLOB_PREFIXES {
                let deleted =
                    delete_blobs_strictly_under_prefix(blob_store, &format!("{prefix}/{project}"))
                        .outside()
                        .await
                        .map_err(Trouble::Here)?;
                if deleted > 0 {
                    found.insert(*project);
                    cleanup.files += deleted;
                }
            }
        }
        Ok(true)
    }

    /// Writes down what a look everywhere came to: `found` had something, which the next run
    /// looks for once more, and nothing is left of the others. How many of those are new.
    async fn write_down(
        &self,
        projects: &[Uuid],
        found: &BTreeSet<Uuid>,
    ) -> Result<usize, sqlx::Error> {
        let (found, empty): (Vec<Uuid>, Vec<Uuid>) = projects
            .iter()
            .copied()
            .partition(|project| found.contains(project));
        sqlx::query(
            r#"UPDATE "ou_deleted_projects" SET "empty_at" = NULL WHERE "project_id" = ANY($1)"#,
        )
        .bind(&found)
        .execute(self.pool)
        .await?;
        let finished: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "ou_deleted_projects" SET "empty_at" = now()
               WHERE "project_id" = ANY($1) AND "empty_at" IS NULL RETURNING "project_id""#,
        )
        .bind(&empty)
        .fetch_all(self.pool)
        .await?;
        if !finished.is_empty() {
            tracing::info!(
                "{DELETE_TELEMETRY_OF_DELETED_PROJECTS}: nothing is left of {} deleted project(s): {}",
                finished.len(),
                names(&finished)
            );
        }
        sqlx::query(
            r#"UPDATE "ou_deleted_projects" SET "empty_at" = now() WHERE "project_id" = ANY($1)"#,
        )
        .bind(&empty)
        .execute(self.pool)
        .await?;
        sqlx::query(
            r#"DELETE FROM "ou_deleted_projects"
               WHERE "project_id" = ANY($1) AND "deleted_at" <= now() - make_interval(secs => $2)"#,
        )
        .bind(&empty)
        .bind(self.options.looked_for.as_secs_f64())
        .execute(self.pool)
        .await?;
        Ok(finished.len())
    }

    /// ` AND database = … AND table = …`: what a `system` table says of `table`'s own storage.
    fn push_whose_table(&self, read: &mut Statement, table: &str) {
        read.push_sql(" AND database = ");
        read.push_param(ChParamType::String, self.clickhouse.database());
        read.push_sql(" AND table = ");
        read.push_param(ChParamType::String, format!("{table}Local"));
    }

    async fn answers(
        &self,
        read: &Statement,
        settings: &QuerySettings,
    ) -> Result<Vec<Value>, ClickHouseError> {
        self.clickhouse
            .query_statement_json_values(read, settings)
            .await
    }
}

/// A read with two of ClickHouse's threads, however much it has to go through: the ceilings an
/// operator set for reads (`CLICKHOUSE_READ_MAX_ROWS_TO_READ` and its neighbours) are for others.
fn read_settings() -> QuerySettings {
    let settings = QuerySettings {
        max_execution_time_secs: Some(120),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        max_threads: Some(2),
        ..QuerySettings::default()
    };
    ["max_rows_to_read", "max_bytes_to_read", "max_result_rows"]
        .into_iter()
        .fold(settings, |settings, ceiling| {
            settings.with_additional(ceiling, SettingValue::Int(0))
        })
}

/// ` WHERE projectId IN …`: the rows of `projects`.
fn push_whose(statement: &mut Statement, projects: &[Uuid]) {
    let ids: Vec<String> = projects.iter().map(Uuid::to_string).collect();
    statement.push_sql(" WHERE projectId IN ");
    statement.push_text_in_list(&ids, false);
}

/// The first of `projects`, for the log.
fn names(projects: &[Uuid]) -> String {
    let named: Vec<String> = projects
        .iter()
        .take(PROJECTS_NAMED)
        .map(Uuid::to_string)
        .collect();
    let more = projects.len() - named.len();
    if more == 0 {
        named.join(", ")
    } else {
        format!("{} and {more} more", named.join(", "))
    }
}

fn text<'a>(row: &'a Value, column: &str) -> Result<&'a str, Trouble> {
    row.get(column)
        .and_then(Value::as_str)
        .ok_or_else(|| Trouble::Here(format!("ClickHouse answered no {column}: {row}")))
}

/// A count ClickHouse answered, as a number or, as it writes 64-bit ones, as text.
fn number(row: &Value, column: &str) -> Result<u64, Trouble> {
    let value = row.get(column);
    value
        .and_then(Value::as_u64)
        .or_else(|| value.and_then(Value::as_str)?.parse().ok())
        .ok_or_else(|| Trouble::Here(format!("ClickHouse answered no {column}: {row}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_formats_short_and_truncated_project_lists() {
        assert_eq!(names(&[]), "");
        let two = [Uuid::nil(), Uuid::from_u128(1)];
        assert_eq!(names(&two), format!("{}, {}", two[0], two[1]));

        let many: Vec<Uuid> = (0..(PROJECTS_NAMED + 3))
            .map(|n| Uuid::from_u128(n as u128))
            .collect();
        let text = names(&many);
        assert!(text.ends_with(" and 3 more"), "{text}");
        assert!(text.contains(&many[PROJECTS_NAMED - 1].to_string()));
        assert!(!text.contains(&many[PROJECTS_NAMED].to_string()));
    }

    #[test]
    fn trouble_classifies_sqlx_and_clickhouse_errors() {
        assert!(matches!(
            Trouble::from(sqlx::Error::RowNotFound),
            Trouble::Everywhere(_)
        ));
        assert!(matches!(
            Trouble::from(ClickHouseError::Away("down".to_string())),
            Trouble::Everywhere(_)
        ));
        assert!(matches!(
            Trouble::from(ClickHouseError::Http("bad query".to_string())),
            Trouble::Here(_)
        ));
    }
}
