//! Which metrics a project has, and what their exporters declared of them (Node's
//! `PromQLMetricCatalog.ts` and `PromQLMetricSeriesSource.listStoredMetrics`).
//!
//! PostgreSQL's catalogue (`MetricType`) lists them with their units, which their Prometheus
//! names carry. It does not list every metric, so the names ClickHouse holds points under are
//! asked for too, wherever a name may be one of those.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ou_db_ch::{is_mutable_metric_name, BudgetedRows, QuerySettings, Statement};
use ou_db_pg::{DbError, PgService, PgServiceConfig, PostgresErrorTranslator, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use ou_telemetry::ttl_cache::TtlCache;
use ou_wire::LIMIT_PER_PROJECT;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::metric_names::StoredMetric;
use super::metric_sql::{append_names, Measurements, MetricSource, MetricStore, ReadWindow};
use super::PromEvalError;
use crate::audit_log_access::interaction_props_for_caller;
use crate::kept_lists::{list_budget, whole_list, FoundList, Keep, KeptLists, SortedBy};
use crate::scope::{CallerContext, SnappedWindowCache};
use crate::{AnalyticsApiError, AnalyticsApiState};

/// How long a project's catalogue is remembered (`STORED_METRICS_CACHE_MS`).
const REMEMBERED_FOR: Duration = Duration::from_secs(60);

/// How many projects' catalogues are remembered at once.
const REMEMBERED_PROJECTS: usize = 1_000;

/// Each project's catalogued metrics, remembered for a minute: every selector of every panel
/// asks for them.
#[derive(Debug, Clone)]
pub(crate) struct StoredMetricsCache(Arc<Mutex<TtlCache<Arc<Vec<StoredMetric>>>>>);

impl Default for StoredMetricsCache {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(TtlCache::new(REMEMBERED_PROJECTS))))
    }
}

/// What is remembered of the projects' metrics from one query to the next: their catalogues, and
/// what only their points tell, the names of some and how often each is sent. Without it, each
/// query for a metric that is not there reads all names a project has.
#[derive(Debug, Clone, Default)]
pub struct KnownMetrics {
    pub(crate) catalogues: StoredMetricsCache,
    pub(crate) lists: KeptLists,
}

impl KnownMetrics {
    /// Keeps the names in `cache`, where whoever else reads metrics finds them too.
    pub fn kept_in(cache: SnappedWindowCache) -> Self {
        Self {
            catalogues: StoredMetricsCache::default(),
            lists: KeptLists::new(cache),
        }
    }
}

/// Why a project's catalogue was not read, as the one who asked for its metrics is told.
fn catalogue_not_read(error: DbError) -> PromEvalError {
    match error {
        DbError::QueryTimeout(_) => PromEvalError::Timeout(
            "Reading the list of this project's metrics took too long. Try again in a minute."
                .to_string(),
        ),
        error => PromEvalError::Internal(format!("MetricType: {error}")),
    }
}

/// The metrics a project's catalogue lists, whoever asks: they only decide which rows to read,
/// and the rows themselves are read through the caller's scope. None on an install without
/// PostgreSQL.
pub(in crate::promql_loki) async fn stored_metrics(
    store: MetricStore<'_>,
    project_id: &str,
) -> Result<Arc<Vec<StoredMetric>>, PromEvalError> {
    let (Some(pool), Ok(project)) = (store.pool, Uuid::parse_str(project_id)) else {
        return Ok(Arc::default());
    };
    let remembered = &store.catalogues.0;
    if let Some(metrics) = remembered.lock().get(project_id, Instant::now()) {
        return Ok(metrics);
    }
    let rows: Vec<(String, Option<String>, Option<bool>)> = sqlx::query_as(
        r#"SELECT "name", "unit", "isMonotonic" FROM "MetricType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "name" LIMIT $2"#,
    )
    .bind(project)
    .bind(i64::from(LIMIT_PER_PROJECT))
    .fetch_all(pool)
    .await
    .map_err(|error| {
        catalogue_not_read(PostgresErrorTranslator::translate_sqlx(
            &error,
            Some("MetricType"),
        ))
    })?;
    let metrics: Arc<Vec<StoredMetric>> = Arc::new(
        rows.into_iter()
            .filter(|(name, _, _)| !name.is_empty())
            .map(|(name, unit, is_monotonic)| StoredMetric {
                unit: unit.unwrap_or_default(),
                is_monotonic: is_monotonic == Some(true),
                ..StoredMetric::named(&name)
            })
            .collect(),
    );
    remembered.lock().set(
        project_id,
        Arc::clone(&metrics),
        REMEMBERED_FOR,
        Instant::now(),
    );
    Ok(metrics)
}

/// A metric as the catalogue describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::promql_loki) struct ListedMetric {
    /// In lower case, as its points are stored under.
    pub(in crate::promql_loki) name: String,
    pub(in crate::promql_loki) description: String,
    pub(in crate::promql_loki) unit: String,
    pub(in crate::promql_loki) is_monotonic: Option<bool>,
}

impl ListedMetric {
    /// The metric, as [`stored_metrics`] has it.
    pub(in crate::promql_loki) fn stored(&self) -> StoredMetric {
        StoredMetric {
            unit: self.unit.clone(),
            is_monotonic: self.is_monotonic == Some(true),
            ..StoredMetric::named(&self.name)
        }
    }
}

/// The metrics of the catalogue `caller` may see, by name (`readCatalog`): none for someone who
/// may read metrics but not their catalogue, and on an install without PostgreSQL.
pub(in crate::promql_loki) async fn listed_metrics(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    project_id: &str,
) -> Result<Vec<ListedMetric>, PromEvalError> {
    let Some(pool) = state.pg_pool() else {
        return Ok(Vec::new());
    };
    // A caller a resolver narrowed to some services without saying by which permissions: what the
    // catalogue holds of the others is not theirs.
    let is_narrowed =
        caller.readable_resource_ids.is_some() || !caller.blocked_resource_ids.is_empty();
    if caller.interaction_props.is_none() && is_narrowed {
        return Ok(Vec::new());
    }
    let table = find_pg_table("MetricType")
        .ok_or_else(|| PromEvalError::Internal("MetricType missing from Schema-IR".to_string()))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    let mut query = serde_json::Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    let select = json!({ "name": true, "description": true, "unit": true, "isMonotonic": true });
    let sort = json!({ "name": "ASC" });
    let found = service
        .find_by(
            table,
            query,
            select.as_object(),
            sort.as_object(),
            0,
            LIMIT_PER_PROJECT,
            &interaction_props_for_caller(caller),
            false,
        )
        .await;
    let rows = match found {
        Ok(found) => found.rows,
        Err(DbError::NotAuthorized(_)) => return Ok(Vec::new()),
        Err(error) => return Err(catalogue_not_read(error)),
    };
    Ok(rows
        .iter()
        .map(|row| {
            let text = |column: &str| {
                let value = row.get(column).and_then(Value::as_str);
                value.unwrap_or_default().to_string()
            };
            ListedMetric {
                name: text("name").to_lowercase(),
                description: text("description"),
                unit: text("unit"),
                is_monotonic: row.get("isMonotonic").and_then(Value::as_bool),
            }
        })
        .filter(|metric| !metric.name.is_empty())
        .collect())
}

/// A metric ClickHouse holds points of, and what they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::promql_loki) struct HeldMetric {
    pub(in crate::promql_loki) name: String,
    /// `Gauge`, `Sum`, `Histogram`, ...: none where they were stored without one.
    pub(in crate::promql_loki) point_type: Option<String>,
    pub(in crate::promql_loki) is_monotonic: Option<bool>,
}

impl HeldMetric {
    fn of(row: &Value) -> Option<Self> {
        let text = |column: &str| {
            let value = row.get(column).and_then(Value::as_str);
            value.filter(|value| !value.is_empty())
        };
        Some(Self {
            name: text("name")?.to_string(),
            point_type: text("pointType").map(ToString::to_string),
            is_monotonic: row.get("monotonic").and_then(Value::as_bool),
        })
    }

    /// Whether it only ever goes up, as far as its points say: a sum does, unless it was sent as
    /// one that goes down too.
    pub(in crate::promql_loki) fn is_counter(&self) -> bool {
        self.is_monotonic
            .unwrap_or(self.point_type.as_deref() == Some("Sum"))
    }
}

/// Metrics that nothing but their points tells of, each once: what they are in is not known.
pub(in crate::promql_loki) fn unlisted_metrics(held: &[HeldMetric]) -> Vec<StoredMetric> {
    let mut metrics: BTreeMap<&str, StoredMetric> = BTreeMap::new();
    for metric in held {
        let unlisted = metrics
            .entry(&metric.name)
            .or_insert_with(|| StoredMetric::named(&metric.name));
        unlisted.is_monotonic |= metric.is_counter();
    }
    metrics.into_values().collect()
}

/// What a read answers that another one adds to: none of its own where that took too long, as
/// long as enough `is_known` without it. Names, not an error (`readHistogramPointTypes`).
pub(in crate::promql_loki) fn found_in_time<T: Default>(
    found: Result<T, PromEvalError>,
    is_known: bool,
) -> Result<T, PromEvalError> {
    match found {
        Err(PromEvalError::Timeout(_)) if is_known => Ok(T::default()),
        found => found,
    }
}

/// The budget to read the names of a project's metrics with, in lookups: of a few short columns,
/// so many rows cost little.
const METRIC_NAMES: u64 = 100;

/// The metrics with points in `window` that the caller may read, by name, less those in
/// `except`: once for each type of point they are stored as.
pub(in crate::promql_loki) async fn held_metrics(
    source: &MetricSource<'_>,
    window: ReadWindow,
    except: &[StoredMetric],
) -> Result<FoundList<HeldMetric>, PromEvalError> {
    let window = window.widened(Keep::Values);
    let question = json!({
        "list": if except.is_empty() { "metrics" } else { "unlisted metrics" },
        "window": [window.start_ms, window.end_ms],
        "scope": source.service_filter.cache_key(),
    });
    let read = || read_held_metrics(source, window, except);
    let lists = source.store.lists;
    let mut held = lists
        .list(Keep::Values, source.project_id, &question, read)
        .await?;
    // The catalogue may list more of them than when they were read.
    let listed: BTreeSet<&str> = except.iter().map(|metric| metric.name.as_str()).collect();
    held.entries
        .retain(|metric| !listed.contains(metric.name.as_str()));
    Ok(held)
}

/// [`held_metrics`] from ClickHouse. The names in `except` save it most of the reading: points
/// are sorted by metric, and those of one name are skipped together.
async fn read_held_metrics(
    source: &MetricSource<'_>,
    window: ReadWindow,
    except: &[StoredMetric],
) -> Result<FoundList<HeldMetric>, AnalyticsApiError> {
    let (mutable, others): (Vec<String>, Vec<String>) = except
        .iter()
        .map(|metric| metric.name.clone())
        .partition(|name| is_mutable_metric_name(name));
    let limit = LIMIT_PER_PROJECT as usize;

    let mut points =
        Statement::from_sql("SELECT name, pointType, max(monotonic) AS monotonic FROM ");
    window.append_newest_first(&mut points, SortedBy::MetricName, |points, part, _| {
        points.push_sql(
            "SELECT name, metricPointType AS pointType, max(isMonotonic) AS monotonic FROM ",
        );
        source.append_points(points, part);
        append_names(points, " AND name NOT IN ", &others);
        points.push_sql(" GROUP BY name, metricPointType");
    });
    points.push_sql(&format!(
        " GROUP BY name, pointType ORDER BY name LIMIT {limit}"
    ));

    let mut latest =
        Statement::from_sql("SELECT DISTINCT name, latestPointType AS pointType FROM ");
    source.append_latest_points(&mut latest, window, Measurements::AllBut(&mutable));
    latest.push_sql(&format!(" ORDER BY name LIMIT {limit}"));

    let budget = QuerySettings {
        max_bytes_to_read: Some(0),
        ..list_budget(METRIC_NAMES)
    };
    let whole = whole_list();
    let client = source.store.client;
    let (points, latest) = tokio::try_join!(
        client.query_statement_within_budget(&points, &budget),
        client.query_statement_within_budget(&latest, &whole)
    )?;
    // Each table answers for its own metrics alone.
    let held = |rows: &BudgetedRows, is_mutable: bool| {
        FoundList::of(rows, limit, |row| {
            HeldMetric::of(row).filter(|metric| is_mutable_metric_name(&metric.name) == is_mutable)
        })
    };
    let mut metrics = held(&points, false).and(held(&latest, true));
    metrics.entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(metrics)
}
