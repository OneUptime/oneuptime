//! `Cloud:MoveOffRetiredCloudMetrics` (Node's `Jobs/Cloud/MoveOffRetiredCloudMetrics`): once
//! an hour, every Metrics monitor, dashboard widget and SLO still on a metric its cloud
//! deprecates (Cosmos DB's ServerSideLatency, Pub/Sub's `send_message_operation_count`) is moved
//! again where it now can be, by the moves' own rules ([`super::moves`], [`super::chart_moves`])
//! and with compare-and-set: a Cosmos DB account that reported neither latency when the data
//! migrations ran - idle, or new - moves to the one it reports now, and its monitor's feed says
//! so. Until then its connection keeps reading the old metric for it ([`super::reads`]).
//!
//! This is Node's `MoveMonitorsOffRetiredCloudMetrics.moveAll` and
//! `MoveChartsAndSlosOffRetiredCloudMetrics.moveAll`, run with `tellKept: false`: the job tells
//! only what it moves, as a query nothing can move was told once, by the data migrations. A
//! failure of the monitors' move does not keep the dashboards and SLOs from moving, and the run
//! ends failed.
//!
//! PostgreSQL and the metric store's reads only. A row is written only while it still holds
//! what was read, so a save made meanwhile is never overwritten, and only a row written gets
//! the feed entry that says it was moved. One row that cannot be moved holds no other back: it
//! keeps reading as it did, and is counted.

use super::chart_moves::{
    find_retired_cloud_metric_queries_of_dashboard, find_retired_cloud_metric_query_of_slo,
    move_retired_cloud_metric_queries_of_dashboard, move_retired_cloud_metric_query_of_slo,
};
use super::evidence::find_cosmos_latency_evidence;
use super::feed::{monitor_feed_markdown, slo_feed_markdown};
use super::moves::{
    find_retired_cloud_metric_queries, move_retired_cloud_metric_queries, CosmosLatencyEvidence,
    RetiredCloudMetric, RetiredCloudMetricOutcome, RetiredCloudMetricQuery,
};
use super::project_reads::{self, NAMES_RETIRED_COSMOS_METRIC, NAMES_RETIRED_PUBSUB_METRIC};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::read_whole_json;
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable, GRAY_500, YELLOW_500};
use ou_model_hooks::js;
use ou_model_hooks::monitor_owner_feeds::MONITOR_FEED;
use ou_model_hooks::slo_owners::SLO_FEED;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The job's name in the catalog (`MOVE_OFF_RETIRED_CLOUD_METRICS_JOB_NAME`).
pub const MOVE_OFF_RETIRED_CLOUD_METRICS_JOB: &str = "Cloud:MoveOffRetiredCloudMetrics";

/// The rows read at a time (`PAGE_SIZE`).
pub const PAGE_SIZE: i64 = 500;

/// Only monitors whose steps name one of the two can hold a query of one: wide on purpose
/// (`_` is any character to `LIKE`, and a replacement's name holds the latency's); which query
/// reads a deprecated metric is the moves' to say (`NAMES_PUBSUB_PUBLISH_OPERATIONS`,
/// `NAMES_COSMOS_SERVER_SIDE_LATENCY`).
pub const NAMES_PUBSUB_PUBLISH_OPERATIONS: &str = "%send_message_operation_count%";
pub const NAMES_COSMOS_SERVER_SIDE_LATENCY: &str = "%serversidelatency%";

/// `MonitorFeedEventType.MonitorUpdated`.
pub const MONITOR_UPDATED: &str = "MonitorUpdated";

/// `ServiceLevelObjectiveFeedEventType.ServiceLevelObjectiveUpdated`.
pub const SERVICE_LEVEL_OBJECTIVE_UPDATED: &str = "ServiceLevelObjectiveUpdated";

/// `MonitorType.Metrics`.
const METRICS: &str = "Metrics";

/// How many rows of a kind moved, stayed, and could not be read or written
/// (`RetiredCloudMetricMoveCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MoveCounts {
    /// Rows a query of which moved.
    pub moved: u64,
    /// Rows a query of which stays on a deprecated metric.
    pub kept: u64,
    /// Rows that could not be read or written.
    pub failed: u64,
}

impl MoveCounts {
    fn count(&mut self, outcome: Option<&RetiredCloudMetricOutcome>) {
        if let Some(outcome) = outcome {
            self.moved += u64::from(!outcome.moved.is_empty());
            self.kept += u64::from(!outcome.kept.is_empty());
        }
    }
}

/// One row whose stored column may name a deprecated metric.
#[derive(Debug, Clone)]
struct StoredRow {
    id: Uuid,
    project_id: Uuid,
}

impl From<(Uuid, Uuid)> for StoredRow {
    fn from((id, project_id): (Uuid, Uuid)) -> Self {
        Self { id, project_id }
    }
}

/// A stored JSON column read back (`MoveMonitorsOffRetiredCloudMetrics.parse`): JSON text
/// parsed, nothing for nothing.
fn parse(value: Option<Value>) -> Option<Value> {
    let value = value.filter(|value| !js::is_falsy(Some(value)))?;
    match value {
        Value::String(text) => serde_json::from_str(&text).ok(),
        other => Some(other),
    }
}

/// What `column` of the row holds now that it is its turn. That of a whole page may be more than
/// fits into memory.
async fn read_column(
    pool: &PgPool,
    table: &str,
    column: &str,
    id: Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    // `table` and `column` are this module's own names, never a caller's.
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{column}" FROM "{table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let value = row.map(|row| read_whole_json(&row, column)).transpose()?;
    Ok(parse(value))
}

/// One account's evidence serves every query of it in a row (`evidenceKey`).
fn evidence_key(query: &RetiredCloudMetricQuery) -> String {
    format!("{}\n{}", query.metric_name.to_lowercase(), query.attributes)
}

/// The evidence of each Cosmos DB account the queries read, found once each (`findEvidence`):
/// one that cannot be found is none, and its query stays.
async fn find_evidence(
    deps: &ExecutorDeps,
    project_id: Uuid,
    queries: &[RetiredCloudMetricQuery],
    now: DateTime<Utc>,
    source: &str,
    row: &str,
) -> HashMap<String, Option<CosmosLatencyEvidence>> {
    let mut evidence = HashMap::new();
    for query in queries
        .iter()
        .filter(|query| query.metric == RetiredCloudMetric::CosmosServerSideLatency)
    {
        let key = evidence_key(query);
        if evidence.contains_key(&key) {
            continue;
        }
        let found = match find_cosmos_latency_evidence(
            &deps.pool,
            deps.clickhouse.as_ref(),
            project_id,
            query,
            now,
        )
        .await
        {
            Ok(found) => found,
            // Not known is not moved: the row says what to read instead.
            Err(error) => {
                tracing::error!(
                    "{source}: could not tell which latency the Cosmos DB account of {row} reports: {error}"
                );
                None
            }
        };
        evidence.insert(key, found);
    }
    evidence
}

/// Writes `value` while the row still holds `before` (`writeWhileUnchanged`): whether it did.
async fn write_while_unchanged(
    pool: &PgPool,
    table: &str,
    column: &str,
    id: Uuid,
    value: &Value,
    before: &Value,
) -> Result<bool, sqlx::Error> {
    // `table` and `column` are this module's own names, never a caller's.
    let written: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "{column}" = $1 WHERE "_id" = $2 AND "deletedAt" IS NULL AND "{column}" = $3::jsonb RETURNING "_id""#
    )))
    .bind(value)
    .bind(id)
    .bind(before)
    .fetch_all(pool)
    .await?;
    Ok(!written.is_empty())
}

/// Writes a feed item, saying when it could not be: what was moved stays moved either way.
async fn tell(deps: &ExecutorDeps, feed: FeedTable, item: FeedItem, failure: String) {
    if create_feed_item(&deps.service, feed, item).await.is_none() {
        tracing::error!("{failure}");
    }
}

/// A page of the Metrics monitors not deleted whose steps name one of the two, after `last_id`.
async fn monitor_page(pool: &PgPool, last_id: Option<Uuid>) -> Result<Vec<StoredRow>, sqlx::Error> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "_id", "projectId" FROM "Monitor" WHERE "monitorSteps" IS NOT NULL AND "deletedAt" IS NULL AND "monitorType" = $2 AND ("monitorSteps"::text LIKE $3 OR "monitorSteps"::text LIKE $4) AND ($5::uuid IS NULL OR "_id" > $5) ORDER BY "_id" ASC LIMIT $1"#,
    )
    .bind(PAGE_SIZE)
    .bind(METRICS)
    .bind(NAMES_PUBSUB_PUBLISH_OPERATIONS)
    .bind(NAMES_COSMOS_SERVER_SIDE_LATENCY)
    .bind(last_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(StoredRow::from).collect())
}

/// A page of the rows of `table` not deleted whose `column` names a deprecated metric, after
/// `last_id` (`readPage`).
async fn page_of(
    pool: &PgPool,
    table: &'static str,
    column: &str,
    last_id: Option<Uuid>,
) -> Result<Vec<StoredRow>, sqlx::Error> {
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "projectId" FROM "{table}" WHERE "{column}" IS NOT NULL AND "deletedAt" IS NULL AND ("{column}"::text ILIKE $2 OR "{column}"::text ILIKE $3) AND ($4::uuid IS NULL OR "_id" > $4) ORDER BY "_id" ASC LIMIT $1"#
    )))
    .bind(PAGE_SIZE)
    .bind(NAMES_RETIRED_PUBSUB_METRIC)
    .bind(NAMES_RETIRED_COSMOS_METRIC)
    .bind(last_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(StoredRow::from).collect())
}

/// Whether a page was the last one.
fn is_last_page(rows: &[StoredRow]) -> bool {
    i64::try_from(rows.len()).unwrap_or(i64::MAX) < PAGE_SIZE
}

/// One monitor (`MoveMonitorsOffRetiredCloudMetrics.moveRow`): its queries of a deprecated
/// metric moved, its row written while it holds what was read, and its feed told. The
/// outcome, or none for a row with none, or one saved since it was read.
async fn move_monitor_row(
    deps: &ExecutorDeps,
    row: &StoredRow,
    now: DateTime<Utc>,
    tell_kept: bool,
) -> Result<Option<RetiredCloudMetricOutcome>, sqlx::Error> {
    let stored = read_column(&deps.pool, "Monitor", "monitorSteps", row.id).await?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let queries = find_retired_cloud_metric_queries(&stored);
    if queries.is_empty() {
        return Ok(None);
    }
    let evidence = find_evidence(
        deps,
        row.project_id,
        &queries,
        now,
        "MoveMonitorsOffRetiredCloudMetrics",
        &format!("monitor {}", row.id),
    )
    .await;
    let mut monitor_steps = stored.clone();
    let outcome = move_retired_cloud_metric_queries(&mut monitor_steps, &|query| {
        evidence.get(&evidence_key(query)).copied().flatten()
    });
    if !outcome.moved.is_empty() {
        // Saved again since it was read: its next save is its own.
        if !write_while_unchanged(
            &deps.pool,
            "Monitor",
            "monitorSteps",
            row.id,
            &monitor_steps,
            &stored,
        )
        .await?
        {
            return Ok(None);
        }
        // Its connections stop reading the deprecated metric for it at their next read.
        project_reads::shared().forget(Some(row.project_id));
    }
    // The hourly job tells a move; that a query stays was told once.
    if !tell_kept && outcome.moved.is_empty() {
        return Ok(Some(outcome));
    }
    let item = FeedItem {
        record_id: row.id.to_string(),
        project_id: row.project_id.to_string(),
        event_type: MONITOR_UPDATED.to_string(),
        feed_info_in_markdown: monitor_feed_markdown(&outcome).into_string(),
        display_color: Some(
            if outcome.kept.is_empty() {
                GRAY_500
            } else {
                YELLOW_500
            }
            .to_string(),
        ),
        ..FeedItem::default()
    };
    tell(
        deps,
        MONITOR_FEED,
        item,
        format!(
            "MoveMonitorsOffRetiredCloudMetrics: could not tell monitor {}'s feed.",
            row.id
        ),
    )
    .await;
    Ok(Some(outcome))
}

/// Every Metrics monitor still on a deprecated metric, moved where it can be
/// (`MoveMonitorsOffRetiredCloudMetrics.moveAll`). `tell_kept`: whether a monitor none of
/// whose queries moved is told it stays (the data migration, once); the hourly job tells only
/// a move. Fails only when a page of monitors cannot be read.
pub async fn move_monitors(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    tell_kept: bool,
) -> Result<MoveCounts, sqlx::Error> {
    let mut counts = MoveCounts::default();
    let mut last_id: Option<Uuid> = None;
    loop {
        let rows = monitor_page(&deps.pool, last_id).await?;
        for row in &rows {
            match move_monitor_row(deps, row, now, tell_kept).await {
                Ok(outcome) => counts.count(outcome.as_ref()),
                // One monitor that cannot be moved must not hold the others back: it keeps
                // reading as it did, and a person can move it on its form.
                Err(error) => {
                    counts.failed += 1;
                    tracing::error!(
                        "MoveMonitorsOffRetiredCloudMetrics: could not move monitor {}: {error}",
                        row.id
                    );
                }
            }
        }
        if is_last_page(&rows) {
            break;
        }
        last_id = rows.last().map(|row| row.id);
    }
    if tell_kept || counts.moved > 0 || counts.failed > 0 {
        let failed = if counts.failed > 0 {
            format!("; {} could not be read or written", counts.failed)
        } else {
            String::new()
        };
        tracing::info!(
            "MoveMonitorsOffRetiredCloudMetrics: {} monitor(s) moved off a metric their cloud deprecates; {} left on one, still read for it{failed}.",
            counts.moved,
            counts.kept
        );
    }
    Ok(counts)
}

/// One dashboard (`moveDashboardRow`): its widgets' queries of a deprecated metric moved, and
/// written while it holds what was read. A dashboard has no feed.
async fn move_dashboard_row(
    deps: &ExecutorDeps,
    row: &StoredRow,
    now: DateTime<Utc>,
) -> Result<Option<RetiredCloudMetricOutcome>, sqlx::Error> {
    let stored = read_column(&deps.pool, "Dashboard", "dashboardViewConfig", row.id).await?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let queries = find_retired_cloud_metric_queries_of_dashboard(&stored);
    if queries.is_empty() {
        return Ok(None);
    }
    let evidence = find_evidence(
        deps,
        row.project_id,
        &queries,
        now,
        "MoveChartsAndSlosOffRetiredCloudMetrics",
        &format!("dashboard {}", row.id),
    )
    .await;
    let mut view_config = stored.clone();
    let outcome = move_retired_cloud_metric_queries_of_dashboard(&mut view_config, &|query| {
        evidence.get(&evidence_key(query)).copied().flatten()
    });
    if !outcome.moved.is_empty() {
        if !write_while_unchanged(
            &deps.pool,
            "Dashboard",
            "dashboardViewConfig",
            row.id,
            &view_config,
            &stored,
        )
        .await?
        {
            return Ok(None);
        }
        project_reads::shared().forget(Some(row.project_id));
    }
    Ok(Some(outcome))
}

/// Every dashboard still on a deprecated metric, moved where it can be (`moveDashboards`).
pub async fn move_dashboards(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<MoveCounts, sqlx::Error> {
    let mut counts = MoveCounts::default();
    let mut last_id: Option<Uuid> = None;
    loop {
        let rows = page_of(&deps.pool, "Dashboard", "dashboardViewConfig", last_id).await?;
        for row in &rows {
            match move_dashboard_row(deps, row, now).await {
                Ok(outcome) => counts.count(outcome.as_ref()),
                // One dashboard that cannot be moved must not hold the others back.
                Err(error) => {
                    counts.failed += 1;
                    tracing::error!(
                        "MoveChartsAndSlosOffRetiredCloudMetrics: could not move dashboard {}: {error}",
                        row.id
                    );
                }
            }
        }
        if is_last_page(&rows) {
            break;
        }
        last_id = rows.last().map(|row| row.id);
    }
    Ok(counts)
}

/// One SLO (`moveSloRow`): its metric moved, written while it holds what was read, and its
/// feed told what changed - or, when `tell_kept`, why it stays.
async fn move_slo_row(
    deps: &ExecutorDeps,
    row: &StoredRow,
    now: DateTime<Utc>,
    tell_kept: bool,
) -> Result<Option<RetiredCloudMetricOutcome>, sqlx::Error> {
    let (table, column) = ("ServiceLevelObjective", "metricQueryConfig");
    let Some(stored) = read_column(&deps.pool, table, column, row.id).await? else {
        return Ok(None);
    };
    let Some(query) = find_retired_cloud_metric_query_of_slo(&stored) else {
        return Ok(None);
    };
    let evidence = find_evidence(
        deps,
        row.project_id,
        std::slice::from_ref(&query),
        now,
        "MoveChartsAndSlosOffRetiredCloudMetrics",
        &format!("SLO {}", row.id),
    )
    .await;
    let mut config = stored.clone();
    let outcome = move_retired_cloud_metric_query_of_slo(&mut config, &|candidate| {
        evidence.get(&evidence_key(candidate)).copied().flatten()
    });
    if !outcome.moved.is_empty() {
        if !write_while_unchanged(
            &deps.pool,
            "ServiceLevelObjective",
            "metricQueryConfig",
            row.id,
            &config,
            &stored,
        )
        .await?
        {
            return Ok(None);
        }
    } else if !tell_kept {
        return Ok(Some(outcome));
    }
    let failure = format!(
        "MoveChartsAndSlosOffRetiredCloudMetrics: could not tell SLO {}'s feed.",
        row.id
    );
    match slo_feed_markdown(&outcome) {
        Some(markdown) => {
            let item = FeedItem {
                record_id: row.id.to_string(),
                project_id: row.project_id.to_string(),
                event_type: SERVICE_LEVEL_OBJECTIVE_UPDATED.to_string(),
                feed_info_in_markdown: markdown.into_string(),
                display_color: Some(
                    if outcome.kept.is_empty() {
                        GRAY_500
                    } else {
                        YELLOW_500
                    }
                    .to_string(),
                ),
                ..FeedItem::default()
            };
            tell(deps, SLO_FEED, item, failure).await;
        }
        None => tracing::error!("{failure}"),
    }
    Ok(Some(outcome))
}

/// Every SLO still on a deprecated metric, moved where it can be (`moveSlos`).
pub async fn move_slos(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    tell_kept: bool,
) -> Result<MoveCounts, sqlx::Error> {
    let mut counts = MoveCounts::default();
    let mut last_id: Option<Uuid> = None;
    loop {
        let rows = page_of(
            &deps.pool,
            "ServiceLevelObjective",
            "metricQueryConfig",
            last_id,
        )
        .await?;
        for row in &rows {
            match move_slo_row(deps, row, now, tell_kept).await {
                Ok(outcome) => counts.count(outcome.as_ref()),
                Err(error) => {
                    counts.failed += 1;
                    tracing::error!(
                        "MoveChartsAndSlosOffRetiredCloudMetrics: could not move SLO {}: {error}",
                        row.id
                    );
                }
            }
        }
        if is_last_page(&rows) {
            break;
        }
        last_id = rows.last().map(|row| row.id);
    }
    Ok(counts)
}

/// What the dashboards' and the SLOs' moves did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChartAndSloCounts {
    /// The dashboards'.
    pub dashboards: MoveCounts,
    /// The SLOs'.
    pub slos: MoveCounts,
}

/// Every dashboard and SLO still on a deprecated metric, moved where it can be
/// (`MoveChartsAndSlosOffRetiredCloudMetrics.moveAll`): the dashboards, then the SLOs.
pub async fn move_charts_and_slos(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    tell_kept: bool,
) -> Result<ChartAndSloCounts, sqlx::Error> {
    let dashboards = move_dashboards(deps, now).await?;
    let slos = move_slos(deps, now, tell_kept).await?;
    let failed = dashboards.failed + slos.failed;
    if tell_kept || dashboards.moved + slos.moved + failed > 0 {
        let failed = if failed > 0 {
            format!("; {failed} could not be read or written")
        } else {
            String::new()
        };
        tracing::info!(
            "MoveChartsAndSlosOffRetiredCloudMetrics: {} dashboard(s) and {} SLO(s) moved off a metric their cloud deprecates; {} dashboard(s) and {} SLO(s) left on one{failed}.",
            dashboards.moved,
            slos.moved,
            dashboards.kept,
            slos.kept
        );
    }
    Ok(ChartAndSloCounts { dashboards, slos })
}

/// One run of the job (`moveOffRetiredCloudMetrics`): the monitors, then the dashboards and
/// SLOs, neither telling what stays. A failure in one does not keep the other from running, and
/// the run ends failed.
pub async fn move_off_retired_cloud_metrics(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<JobExecutionResult, HandlerError> {
    let mut failures: Vec<String> = Vec::new();
    let monitors = match move_monitors(deps, now, false).await {
        Ok(counts) => counts,
        Err(error) => {
            tracing::error!("{MOVE_OFF_RETIRED_CLOUD_METRICS_JOB}: monitors: {error}");
            failures.push(format!("the monitors could not be read: {error}"));
            MoveCounts::default()
        }
    };
    let charts = match move_charts_and_slos(deps, now, false).await {
        Ok(counts) => counts,
        Err(error) => {
            tracing::error!("{MOVE_OFF_RETIRED_CLOUD_METRICS_JOB}: dashboards and SLOs: {error}");
            failures.push(format!(
                "the dashboards and SLOs could not be read: {error}"
            ));
            ChartAndSloCounts::default()
        }
    };
    let failed = monitors.failed + charts.dashboards.failed + charts.slos.failed;
    let summary = format!(
        "Moved {} monitor(s), {} dashboard(s) and {} SLO(s) off a metric their cloud deprecates; {} monitor(s), {} dashboard(s) and {} SLO(s) are left on one, still read for them; {failed} could not be read or written.",
        monitors.moved,
        charts.dashboards.moved,
        charts.slos.moved,
        monitors.kept,
        charts.dashboards.kept,
        charts.slos.kept,
    );
    if !failures.is_empty() {
        return Err(HandlerError::Failed(format!(
            "{}. {summary}",
            failures.join("; ")
        )));
    }
    Ok(JobExecutionResult {
        records_processed: monitors.moved + charts.dashboards.moved + charts.slos.moved,
        summary,
    })
}

#[derive(Debug)]
struct MoveOffRetiredCloudMetricsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for MoveOffRetiredCloudMetricsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        move_off_retired_cloud_metrics(&self.deps, Utc::now()).await
    }
}

/// Puts `Cloud:MoveOffRetiredCloudMetrics` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        MOVE_OFF_RETIRED_CLOUD_METRICS_JOB,
        Arc::new(MoveOffRetiredCloudMetricsExecutor { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_stored_column_is_read_as_jsonb_or_as_text_and_nothing_is_nothing() {
        assert_eq!(parse(Some(json!({ "a": 1 }))), Some(json!({ "a": 1 })));
        assert_eq!(parse(Some(json!("{\"a\": 1}"))), Some(json!({ "a": 1 })));
        assert_eq!(parse(Some(json!("not json"))), None);
        assert_eq!(parse(Some(json!(""))), None);
        assert_eq!(parse(Some(Value::Null)), None);
        assert_eq!(parse(None), None);
    }

    #[test]
    fn one_account_s_evidence_is_kept_under_its_name_and_its_filter() {
        let query = |name: &str, attributes: Value| RetiredCloudMetricQuery {
            metric: RetiredCloudMetric::CosmosServerSideLatency,
            metric_variable: None,
            metric_name: name.to_string(),
            attributes,
        };
        assert_eq!(
            evidence_key(&query(
                "Azure_ServerSideLatency_Average",
                json!({ "k": "v" })
            )),
            evidence_key(&query(
                "azure_serversidelatency_average",
                json!({ "k": "v" })
            ))
        );
        assert_ne!(
            evidence_key(&query(
                "azure_serversidelatency_average",
                json!({ "k": "v" })
            )),
            evidence_key(&query(
                "azure_serversidelatency_average",
                json!({ "k": "w" })
            ))
        );
        assert_eq!(
            evidence_key(&query("azure_serversidelatency_average", Value::Null)),
            "azure_serversidelatency_average\nnull"
        );
    }
}
