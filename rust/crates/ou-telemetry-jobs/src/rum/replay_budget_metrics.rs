//! `Rum:PublishSessionReplayBudgetMetrics`, every five minutes: the two
//! session replay storage budgets as metrics (Node's
//! `SessionReplayBudgetMetrics`), so running out of one can page someone
//! instead of only turning a meter red on the Replay Health page.
//!
//! The budgets are the counters the ingest gate charges in the server's cache: one per
//! project per UTC day against the deployment's daily limit
//! (`SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`), one per application per
//! UTC month against the budget set on it. The sweep posts the
//! `oneuptime.rum.session.replay.budget.*` gauges ordinary Metrics monitors
//! alert on:
//!
//! - keyed to a RUM application (its id, `RealUserMonitor`): the project's
//!   daily figure is posted under every application of it that records,
//!   with the same value and only a `projectId` attribute;
//! - only for applications that have ever recorded a replay, in projects
//!   that may record;
//! - the monthly pair only while the application has a monthly budget;
//! - nothing for zero usage, and nothing - never 0 - for a counter that
//!   cannot be read.

use crate::telemetry_usage::billed::SESSION_REPLAY_BUDGET_METRIC_NAMES;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::try_join_all;
use ou_cache::CacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// The job's name (`PUBLISH_SESSION_REPLAY_BUDGET_METRICS_JOB_NAME`).
pub const PUBLISH_SESSION_REPLAY_BUDGET_METRICS: &str = "Rum:PublishSessionReplayBudgetMetrics";

/// Applications per page (`SESSION_REPLAY_BUDGET_SWEEP_PAGE_SIZE`).
pub const SESSION_REPLAY_BUDGET_SWEEP_PAGE_SIZE: i64 = 500;

/// Pages failing in a row that end a sweep: the database or ClickHouse is
/// down for everyone (`SESSION_REPLAY_BUDGET_SWEEP_MAX_CONSECUTIVE_FAILED_PAGES`).
pub const SESSION_REPLAY_BUDGET_SWEEP_MAX_CONSECUTIVE_FAILED_PAGES: u32 = 3;

/// How long a sweep may go on: before the next tick (`SWEEP_DEADLINE_SECONDS`).
pub const SWEEP_DEADLINE_SECONDS: i64 = 210;

/// The days the series are kept when the instance says nothing
/// (`GlobalConfig.monitorMetricRetentionInDays`'s default).
const DEFAULT_RETENTION_DAYS: i64 = 30;

/// "GB" in session replay is GiB everywhere: the gate, `/config` and the UI.
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// The ingest gate's default daily limit
/// (`DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`).
pub const DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: i64 = 1024 * 1024 * 1024;

/// JavaScript's largest exact integer: a limit past it is not taken.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// Counters read at once (`BYTE_COUNTER_MGET_CHUNK_SIZE`).
const BYTE_COUNTER_READ_CHUNK_SIZE: usize = 500;

const PROJECT_DAILY_USED_BYTES: &str = SESSION_REPLAY_BUDGET_METRIC_NAMES[0];
const PROJECT_DAILY_USED_PERCENT: &str = SESSION_REPLAY_BUDGET_METRIC_NAMES[1];
const APPLICATION_MONTHLY_USED_BYTES: &str = SESSION_REPLAY_BUDGET_METRIC_NAMES[2];
const APPLICATION_MONTHLY_USED_PERCENT: &str = SESSION_REPLAY_BUDGET_METRIC_NAMES[3];

/// The minutes between two points (`SESSION_REPLAY_BUDGET_METRIC_INTERVAL_MINUTES`).
const INTERVAL_MINUTES: u32 = 5;

/// A series' description, as the metric catalog shows it (`getDescription`).
pub fn metric_description(name: &str) -> String {
    let every_interval =
        format!("Written every {INTERVAL_MINUTES} minutes while usage is above zero");
    let shared = "with the same value on every application that records (session replay on): aggregate with Max, never Sum";
    match name {
        PROJECT_DAILY_USED_BYTES => format!("Session replay upload bytes counted against the project's daily limit since 00:00 UTC, all applications together, as the recorders sent them (usually compressed). {every_interval}, {shared}."),
        PROJECT_DAILY_USED_PERCENT => format!("The project's session replay bytes today as a percent of this deployment's daily limit, rounded down to 0.01. At 100 or more, recorders are told to stop until 00:00 UTC. {every_interval}, {shared}."),
        APPLICATION_MONTHLY_USED_BYTES => format!("Session replay upload bytes charged to this application's monthly budget since the 1st of the month (UTC), counted only while a budget is set. {every_interval}, and only for applications with a monthly budget."),
        _ => format!("This application's session replay bytes this month as a percent of its monthly budget, rounded down to 0.01. At 100 or more, its recorders are told to stop until the 1st of next month (UTC) or until the budget is raised. {every_interval}, and only for applications with a monthly budget."),
    }
}

/// A series' unit (`getUnit`).
pub fn metric_unit(name: &str) -> &'static str {
    match name {
        PROJECT_DAILY_USED_BYTES | APPLICATION_MONTHLY_USED_BYTES => "By",
        _ => "%",
    }
}

/// Percent of a budget used, rounded DOWN to 0.01, so `>= 100` holds exactly
/// when the gate takes the budget as spent; none without a usable limit
/// (`computePercentUsed`). A negative count reads as 0.
pub fn percent_used(used_bytes: f64, limit_bytes: f64) -> Option<f64> {
    if !limit_bytes.is_finite() || limit_bytes <= 0.0 || !used_bytes.is_finite() {
        return None;
    }
    Some((used_bytes.max(0.0) / limit_bytes * 10_000.0).floor() / 100.0)
}

/// An application's monthly budget in bytes, or none for no budget: GiB
/// above 0, rounded down to a whole byte (`getMonthlyBudgetInBytes`).
pub fn monthly_budget_in_bytes(monthly_budget_in_gb: Option<f64>) -> Option<f64> {
    monthly_budget_in_gb
        .filter(|gb| gb.is_finite() && *gb > 0.0)
        .map(|gb| (gb * BYTES_PER_GIB).floor())
}

/// A project's daily counter (`getDailyProjectByteKey`).
pub fn daily_project_byte_key(project_id: Uuid, now: DateTime<Utc>) -> String {
    format!("replay:rate:bytes:{project_id}:{}", now.format("%Y-%m-%d"))
}

/// An application's monthly counter (`getMonthlyApplicationByteKey`).
pub fn monthly_application_byte_key(
    project_id: Uuid,
    application_id: Uuid,
    now: DateTime<Utc>,
) -> String {
    format!(
        "replay:rate:bytes-month:{project_id}:{application_id}:{}",
        now.format("%Y-%m")
    )
}

/// A counter as Node reads it (`parseCounterValue`): `parseInt`, an absent
/// or non-numeric one 0.
fn parse_counter_value(value: Option<&str>) -> f64 {
    let Some(text) = value else {
        return 0.0;
    };
    let trimmed = ou_config::js::trim(text);
    let (sign, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (-1.0, &trimmed[1..]),
        Some(b'+') => (1.0, &trimmed[1..]),
        _ => (1.0, trimmed),
    };
    let leading: String = digits.chars().take_while(char::is_ascii_digit).collect();
    leading.parse::<f64>().map_or(0.0, |n| sign * n)
}

/// One application the sweep reads (`SessionReplayBudgetApplication`).
#[derive(Debug, Clone, PartialEq)]
struct BudgetApplication {
    id: Uuid,
    project_id: Uuid,
    name: String,
    monthly_budget_in_bytes: Option<f64>,
}

/// Inputs for a single session replay budget gauge row (`buildMetricRow`).
#[derive(Debug, Clone, Copy)]
pub struct BudgetMetricRowInput<'a> {
    /// Owning project.
    pub project_id: Uuid,
    /// RUM application entity ID.
    pub application_id: Uuid,
    /// Metric series name.
    pub name: &'a str,
    /// Gauge value.
    pub value: f64,
    /// Metric attributes.
    pub attributes: &'a Map<String, Value>,
    /// Ingestion timestamp.
    pub ingestion: DateTime<Utc>,
    /// Retention timestamp.
    pub retention: DateTime<Utc>,
}

/// A gauge of a budget, as Node writes it (`buildMetricRow`).
pub fn budget_metric_row(input: &BudgetMetricRowInput<'_>) -> Value {
    let BudgetMetricRowInput {
        project_id,
        application_id,
        name,
        value,
        attributes,
        ingestion,
        retention,
    } = *input;
    let at = ingestion.format("%Y-%m-%d %H:%M:%S").to_string();
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": at,
        "projectId": project_id.to_string(),
        "primaryEntityId": application_id.to_string(),
        "primaryEntityType": "RealUserMonitor",
        "name": name,
        "aggregationTemporality": null,
        "metricPointType": "Gauge",
        "time": at,
        "startTime": null,
        // Milliseconds, as JavaScript's dates hold them (`toUnixNano`).
        "timeUnixNano": (i128::from(ingestion.timestamp_millis()) * 1_000_000).to_string(),
        "startTimeUnixNano": null,
        "attributes": attributes,
        "isMonotonic": null,
        "count": null,
        "sum": null,
        "min": null,
        "max": null,
        "bucketCounts": [],
        "explicitBounds": [],
        "value": value,
        "retentionDate": retention.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

/// The rows of one application (`buildApplicationRows`): the project's daily
/// pair, and the application's monthly pair while it has a budget; nothing
/// for a zero or an unreadable count.
fn application_rows(
    application: &BudgetApplication,
    project_daily_used_bytes: Option<f64>,
    application_monthly_used_bytes: Option<f64>,
    daily_byte_limit: f64,
    ingestion: DateTime<Utc>,
    retention: DateTime<Utc>,
) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut push_pair = |bytes_metric: &str,
                         percent_metric: &str,
                         used: Option<f64>,
                         limit: Option<f64>,
                         attributes: Map<String, Value>| {
        let Some(used) = used.filter(|used| used.is_finite()) else {
            return;
        };
        let used = used.max(0.0);
        if used == 0.0 {
            return;
        }
        rows.push(budget_metric_row(&BudgetMetricRowInput {
            project_id: application.project_id,
            application_id: application.id,
            name: bytes_metric,
            value: used,
            attributes: &attributes,
            ingestion,
            retention,
        }));
        if let Some(percent) = limit.and_then(|limit| percent_used(used, limit)) {
            rows.push(budget_metric_row(&BudgetMetricRowInput {
                project_id: application.project_id,
                application_id: application.id,
                name: percent_metric,
                value: percent,
                attributes: &attributes,
                ingestion,
                retention,
            }));
        }
    };
    let mut project_attributes = Map::new();
    project_attributes.insert(
        "projectId".to_string(),
        json!(application.project_id.to_string()),
    );
    push_pair(
        PROJECT_DAILY_USED_BYTES,
        PROJECT_DAILY_USED_PERCENT,
        project_daily_used_bytes,
        Some(daily_byte_limit),
        project_attributes.clone(),
    );
    if let Some(budget) = application.monthly_budget_in_bytes {
        let mut monthly_attributes = project_attributes;
        monthly_attributes.insert(
            "rumApplicationId".to_string(),
            json!(application.id.to_string()),
        );
        if !application.name.trim().is_empty() {
            monthly_attributes.insert(
                "rumApplicationName".to_string(),
                json!(application.name.clone()),
            );
        }
        push_pair(
            APPLICATION_MONTHLY_USED_BYTES,
            APPLICATION_MONTHLY_USED_PERCENT,
            application_monthly_used_bytes,
            Some(budget),
            monthly_attributes,
        );
    }
    rows
}

/// The counters of `keys`, in their order; none when the cache cannot be read
/// (`readByteCounters`): an unknown count is never posted as 0.
async fn read_byte_counters(cache: &dyn CacheBackend, keys: &[String]) -> Option<Vec<f64>> {
    let mut counters = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(BYTE_COUNTER_READ_CHUNK_SIZE) {
        match try_join_all(chunk.iter().map(|key| cache.get(key))).await {
            Ok(values) => {
                counters.extend(
                    values
                        .iter()
                        .map(|value| parse_counter_value(value.as_deref())),
                );
            }
            Err(err) => {
                tracing::warn!(
                    "SessionReplayUsage: could not read {} byte counters: {err}",
                    keys.len()
                );
                return None;
            }
        }
    }
    Some(counters)
}

/// What a sweep did (`SessionReplayBudgetSweepSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayBudgetSweepSummary {
    /// Why it ended: only `done` means every application was looked at.
    pub stop_reason: &'static str,
    /// Pages read.
    pub pages_scanned: u64,
    /// Pages that failed.
    pub pages_failed: u64,
    /// Applications read.
    pub applications_scanned: u64,
    /// Rows written.
    pub rows_written: u64,
    /// A project's daily counter past twice the limit this worker uses: the
    /// ingest probably reads another `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`.
    pub daily_limit_mismatch_suspected: bool,
}

/// The sweep's stores.
#[derive(Debug, Clone, Copy)]
struct Sweep<'a> {
    deps: &'a ExecutorDeps,
    clickhouse: &'a ClickHouseClient,
    daily_byte_limit: f64,
    ingestion: DateTime<Utc>,
    retention: DateTime<Utc>,
}

impl Sweep<'_> {
    fn pool(&self) -> &PgPool {
        &self.deps.pool
    }

    /// One page: (rows written, counters readable, daily limit mismatch).
    async fn publish_page(
        &self,
        page: &[BudgetApplication],
        registered: &mut BTreeSet<String>,
    ) -> Result<(u64, bool, bool), String> {
        let project_ids: Vec<Uuid> = page
            .iter()
            .map(|application| application.project_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let allowed: BTreeSet<Uuid> = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "Project" WHERE "_id" = ANY($1) AND "isSessionReplayAllowed" = true AND "deletedAt" IS NULL"#,
        )
        .bind(&project_ids)
        .fetch_all(self.pool())
        .await
        .map_err(|err| err.to_string())?
        .into_iter()
        .collect();
        let applications: Vec<&BudgetApplication> = page
            .iter()
            .filter(|application| allowed.contains(&application.project_id))
            .collect();
        if applications.is_empty() {
            return Ok((0, true, false));
        }

        let mut keys: Vec<String> = Vec::new();
        let mut daily_index: HashMap<Uuid, usize> = HashMap::new();
        let mut monthly_index: HashMap<Uuid, usize> = HashMap::new();
        for application in &applications {
            daily_index
                .entry(application.project_id)
                .or_insert_with(|| {
                    keys.push(daily_project_byte_key(
                        application.project_id,
                        self.ingestion,
                    ));
                    keys.len() - 1
                });
            if application.monthly_budget_in_bytes.is_some() {
                monthly_index.insert(application.id, keys.len());
                keys.push(monthly_application_byte_key(
                    application.project_id,
                    application.id,
                    self.ingestion,
                ));
            }
        }
        let Some(counters) = read_byte_counters(self.deps.cache.as_ref(), &keys).await else {
            return Ok((0, false, false));
        };
        let read = |index: Option<&usize>| index.and_then(|index| counters.get(*index)).copied();
        let mismatch = daily_index.values().any(|index| {
            counters.get(*index).is_some_and(|used| {
                self.daily_byte_limit > 0.0 && *used > self.daily_byte_limit * 2.0
            })
        });

        let mut rows: Vec<Value> = Vec::new();
        let mut names_by_project: HashMap<Uuid, BTreeSet<String>> = HashMap::new();
        for application in applications {
            let application_rows = application_rows(
                application,
                read(daily_index.get(&application.project_id)),
                read(monthly_index.get(&application.id)),
                self.daily_byte_limit,
                self.ingestion,
                self.retention,
            );
            for row in application_rows {
                if let Some(name) = row.get("name").and_then(Value::as_str) {
                    names_by_project
                        .entry(application.project_id)
                        .or_default()
                        .insert(name.to_string());
                }
                rows.push(row);
            }
        }
        if rows.is_empty() {
            return Ok((0, true, mismatch));
        }
        // One insert per page, however many applications it covers.
        let mut body = Vec::with_capacity(rows.len() * 512);
        for row in &rows {
            body.extend_from_slice(&serde_json::to_vec(row).map_err(|err| err.to_string())?);
            body.push(b'\n');
        }
        self.clickhouse
            .insert_json_each_row_bytes("MetricItemV3", &body)
            .await
            .map_err(|err| err.to_string())?;
        self.register_metric_names(names_by_project, registered)
            .await;
        Ok((
            u64::try_from(rows.len()).unwrap_or(u64::MAX),
            true,
            mismatch,
        ))
    }

    /// Puts the names in each project's metric catalog, with their unit, so
    /// the picker and the monitor builder offer them; once per project and
    /// name a sweep. A failure only delays the names (`registerMetricNames`).
    async fn register_metric_names(
        &self,
        names_by_project: HashMap<Uuid, BTreeSet<String>>,
        registered: &mut BTreeSet<String>,
    ) {
        for (project_id, names) in names_by_project {
            let entries: Vec<ou_telemetry::metric_catalog::MetricTypeEntry> = names
                .into_iter()
                .filter(|name| registered.insert(format!("{project_id}:{name}")))
                .map(|name| ou_telemetry::metric_catalog::MetricTypeEntry {
                    description: Some(metric_description(&name)),
                    unit: Some(metric_unit(&name).to_string()),
                    name,
                    ..ou_telemetry::metric_catalog::MetricTypeEntry::default()
                })
                .collect();
            if entries.is_empty() {
                continue;
            }
            ou_telemetry::metric_catalog::index_metric_name_service_name_map(
                self.pool(),
                &self.deps.service,
                self.deps.valkey.as_deref(),
                &project_id.to_string(),
                &entries,
            )
            .await;
        }
    }
}

/// The days the series are kept (`GlobalConfig.monitorMetricRetentionInDays`).
pub async fn monitor_metric_retention_days(pool: &PgPool) -> i64 {
    match sqlx::query_scalar::<_, Option<i32>>(
        r#"SELECT "monitorMetricRetentionInDays" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await
    {
        Ok(Some(Some(days))) if days > 0 => i64::from(days),
        Ok(_) => DEFAULT_RETENTION_DAYS,
        Err(err) => {
            tracing::error!("could not read the monitor metric retention; using the default: {err}");
            one_failed("monitor metric retention", &err);
            DEFAULT_RETENTION_DAYS
        }
    }
}

/// Every application that records, a page at a time, each page published
/// (`publishAll`), until `should_continue` says no or the sweep's deadline
/// passes.
pub async fn publish_all(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    daily_byte_limit: f64,
    now: DateTime<Utc>,
    should_continue: &(dyn Fn() -> bool + Send + Sync),
) -> ReplayBudgetSweepSummary {
    let mut summary = ReplayBudgetSweepSummary {
        stop_reason: "done",
        pages_scanned: 0,
        pages_failed: 0,
        applications_scanned: 0,
        rows_written: 0,
        daily_limit_mismatch_suspected: false,
    };
    let sweep = Sweep {
        deps,
        clickhouse,
        daily_byte_limit,
        ingestion: now,
        retention: now + ChronoDuration::days(monitor_metric_retention_days(&deps.pool).await),
    };
    let stop_at = now + ChronoDuration::seconds(SWEEP_DEADLINE_SECONDS);
    let mut registered: BTreeSet<String> = BTreeSet::new();
    let mut cursor = Uuid::nil();
    let mut consecutive_failed = 0u32;
    loop {
        if !should_continue() {
            summary.stop_reason = "lock-lost";
            break;
        }
        if Utc::now() >= stop_at {
            summary.stop_reason = "deadline";
            break;
        }
        let page: Vec<(Uuid, Uuid, Option<String>, Option<f64>)> = match sqlx::query_as(
            r#"SELECT "_id", "projectId", "name", "sessionReplayMonthlyBudgetInGB"::float8
               FROM "RumApplication"
               WHERE "isSessionReplayEnabled" = true AND "sessionReplayLastChunkReceivedAt" IS NOT NULL
                 AND "deletedAt" IS NULL AND "_id" > $1
               ORDER BY "_id" ASC LIMIT $2"#,
        )
        .bind(cursor)
        .bind(SESSION_REPLAY_BUDGET_SWEEP_PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        {
            Ok(page) => page,
            Err(err) => {
                summary.stop_reason = "page-fetch-failed";
                tracing::error!("SessionReplayBudgetMetrics: could not read the applications after {cursor}; ending this sweep: {err}"); one_failed("pages of applications", &err);
                break;
            }
        };
        let Some(last) = page.last().map(|row| row.0) else {
            break;
        };
        let full =
            i64::try_from(page.len()).unwrap_or(i64::MAX) >= SESSION_REPLAY_BUDGET_SWEEP_PAGE_SIZE;
        let page_start = cursor;
        cursor = last;
        summary.pages_scanned += 1;
        summary.applications_scanned += u64::try_from(page.len()).unwrap_or(u64::MAX);
        let applications: Vec<BudgetApplication> = page
            .into_iter()
            .map(|(id, project_id, name, budget)| BudgetApplication {
                id,
                project_id,
                name: name.unwrap_or_default(),
                monthly_budget_in_bytes: monthly_budget_in_bytes(budget),
            })
            .collect();
        match sweep.publish_page(&applications, &mut registered).await {
            Ok((_, false, _)) => {
                summary.stop_reason = "counters-unavailable";
                tracing::warn!(
                    "SessionReplayBudgetMetrics: the budget counters could not be read from Redis, so the applications after {page_start} are not published this tick ({} row(s) from earlier pages were; an unknown count is never posted as 0).",
                    summary.rows_written
                );
                one_failed(
                    "pages of applications",
                    &"the budget counters could not be read",
                );
                break;
            }
            Ok((rows, true, mismatch)) => {
                summary.rows_written += rows;
                summary.daily_limit_mismatch_suspected |= mismatch;
                consecutive_failed = 0;
            }
            Err(err) => {
                summary.pages_failed += 1;
                consecutive_failed += 1;
                tracing::error!(
                    "SessionReplayBudgetMetrics: could not publish the {} application(s) after {page_start}; skipping them this tick: {err}",
                    applications.len()
                );
                one_failed("pages of applications", &err);
                if consecutive_failed >= SESSION_REPLAY_BUDGET_SWEEP_MAX_CONSECUTIVE_FAILED_PAGES {
                    summary.stop_reason = "too-many-failed-pages";
                    break;
                }
            }
        }
        if !full {
            break;
        }
    }
    if summary.daily_limit_mismatch_suspected {
        tracing::warn!(
            "SessionReplayBudgetMetrics: a project's daily session replay counter is more than twice the daily limit this worker uses ({daily_byte_limit} bytes). The ingest pods probably read a different SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY, so the published daily percentages are measured against the wrong limit - set it for every component (on Helm, in the chart-wide extraEnv, and also in app.extraEnv or worker.extraEnv if either is set, because a component's own list replaces the chart-wide one)."
        );
    }
    summary
}

/// Runs [`PUBLISH_SESSION_REPLAY_BUDGET_METRICS`] as the worker runs it.
#[derive(Debug)]
pub struct PublishSessionReplayBudgetMetrics {
    deps: ExecutorDeps,
    daily_byte_limit: f64,
}

impl PublishSessionReplayBudgetMetrics {
    /// The job, with the daily limit the ingest gate enforces
    /// (`SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`, read as the gate reads it).
    pub fn new(deps: ExecutorDeps) -> Self {
        let mut warnings = Vec::new();
        let daily_byte_limit = deps.env.parse_int(
            "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY",
            DEFAULT_SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY,
            Some(1),
            Some(MAX_SAFE_INTEGER),
            &mut warnings,
        ) as f64;
        Self {
            deps,
            daily_byte_limit,
        }
    }
}

#[async_trait]
impl DomainJobExecutor for PublishSessionReplayBudgetMetrics {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(clickhouse) = self.deps.clickhouse.as_ref() else {
            return Err(HandlerError::Failed(format!(
                "{PUBLISH_SESSION_REPLAY_BUDGET_METRICS} needs ClickHouse, where the series are written, and this server has none."
            )));
        };
        let deadline = ctx.deadline.clone();
        let summary = publish_all(
            &self.deps,
            clickhouse,
            self.daily_byte_limit,
            Utc::now(),
            &move || !deadline.has_passed(),
        )
        .await;
        let words = format!(
            "{PUBLISH_SESSION_REPLAY_BUDGET_METRICS}: {}, {} row(s) for {} application(s).",
            summary.stop_reason, summary.rows_written, summary.applications_scanned
        );
        tracing::debug!("{words}");
        Ok(JobExecutionResult {
            records_processed: summary.rows_written,
            summary: words,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_runtime::job_failures::heard;

    #[test]
    fn percent_is_rounded_down_and_never_capped() {
        assert_eq!(percent_used(999.0, 1000.0), Some(99.9));
        assert_eq!(percent_used(999_999.0, 1_000_000.0), Some(99.99));
        assert_eq!(percent_used(1500.0, 1000.0), Some(150.0));
        assert_eq!(percent_used(-5.0, 1000.0), Some(0.0));
        assert_eq!(percent_used(5.0, 0.0), None);
    }

    #[test]
    fn a_monthly_budget_is_gib_above_zero() {
        assert_eq!(monthly_budget_in_bytes(Some(1.5)), Some(1_610_612_736.0));
        assert_eq!(monthly_budget_in_bytes(Some(0.0)), None);
        assert_eq!(monthly_budget_in_bytes(None), None);
    }

    #[test]
    fn counters_are_read_as_node_reads_them() {
        assert_eq!(parse_counter_value(Some("1234")), 1234.0);
        assert_eq!(parse_counter_value(Some(" 12abc")), 12.0);
        assert_eq!(parse_counter_value(Some("-7")), -7.0);
        assert_eq!(parse_counter_value(Some("x")), 0.0);
        assert_eq!(parse_counter_value(None), 0.0);
    }

    #[test]
    fn zero_or_unread_usage_posts_nothing() {
        let application = BudgetApplication {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            name: "web".to_string(),
            monthly_budget_in_bytes: Some(1000.0),
        };
        let now = Utc::now();
        assert!(application_rows(&application, Some(0.0), None, 1000.0, now, now).is_empty());
        let rows = application_rows(&application, Some(500.0), Some(250.0), 1000.0, now, now);
        let names: Vec<&str> = rows.iter().filter_map(|row| row["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                PROJECT_DAILY_USED_BYTES,
                PROJECT_DAILY_USED_PERCENT,
                APPLICATION_MONTHLY_USED_BYTES,
                APPLICATION_MONTHLY_USED_PERCENT
            ]
        );
        assert_eq!(rows[3]["value"], json!(25.0));
        assert_eq!(rows[2]["attributes"]["rumApplicationName"], "web");
        assert!(rows[0]["attributes"].get("rumApplicationId").is_none());
    }

    #[tokio::test]
    async fn monitor_metric_retention_days_reports_failure_when_database_is_closed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        pool.close().await;
        let (days, failures) = heard(monitor_metric_retention_days(&pool)).await;
        assert_eq!(days, DEFAULT_RETENTION_DAYS);
        assert!(
            failures
                .iter()
                .any(|failure| failure.what == "monitor metric retention"),
            "{failures:?}"
        );
        Ok(())
    }
}
