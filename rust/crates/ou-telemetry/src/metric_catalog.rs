//! Node's `TelemetryUtil.indexMetricNameServiceNameMap`
//! (`Common/Server/Utils/Telemetry/Telemetry.ts`): the metric catalog, one
//! `MetricType` row per project and metric name, with its description, unit,
//! counter semantics and the services that send it.
//!
//! A fence keeps the steady state off Postgres: each metric of a batch is
//! fingerprinted (its scalars) under a key of its project, name and the
//! batch's services, compared and claimed in Valkey (`otel-maintenance-fence`,
//! five minutes with jitter) behind a per-process memo; a server without Valkey
//! is one process, whose memo is the fence. Only a metric whose
//! fingerprint changed is read and written: an absent value is "unknown", not
//! "clear"; a scalar change is one hook-free `UPDATE`; a new service is an
//! additive insert into `MetricTypeService`; a new metric is created through
//! the service, as `MetricTypeService.create` creates it, and a create lost to
//! a concurrent one is reconciled against the winner. One metric that fails is
//! logged and its fence released, and the others still go.

use crate::cache_generations::CacheGenerations;
use crate::container_stats_percent_unit::keeps_stored_percent_unit;
use crate::ttl_cache::{SystemClock, TtlCache};
use fred::prelude::{Client, ClientLike, Error as FredError, KeysInterface, LuaInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::{find_table, InteractionProps, PgService};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// The namespace of the fences (shared with the OTLP maintenance fences).
pub const METRIC_TYPE_FENCE_NAMESPACE: &str = "otel-maintenance-fence";
/// How long a fence holds, before its jitter.
pub const METRIC_TYPE_FENCE_TTL_SECONDS: u64 = 5 * 60;
/// The most fences the per-process memo keeps.
pub const METRIC_TYPE_FENCE_L1_MAX_ENTRIES: usize = 50_000;
/// The generations a `MetricType` create moves on (`MetricTypeService`'s
/// catalog cache), by project.
pub const METRIC_TYPE_CATALOG_GENERATION_NAMESPACE: &str = "metric-type-catalog-generation";
const METRIC_TYPE_CATALOG_GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// `GlobalCache`'s compare-and-claim: sets the key when it holds anything
/// else, and says whether it did.
const SET_STRING_IF_CHANGED_SCRIPT: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then return 0 else redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2]) return 1 end";

static FENCE_MEMO: LazyLock<Mutex<TtlCache<String>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(METRIC_TYPE_FENCE_L1_MAX_ENTRIES)));

/// One metric of a batch, as the batch saw it (Node's `MetricType` in the
/// `metricNameServiceNameMap`). `None` is "this producer didn't say".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricTypeEntry {
    /// The metric's name.
    pub name: String,
    /// Its description.
    pub description: Option<String>,
    /// Its unit.
    pub unit: Option<String>,
    /// Whether it is a monotonic counter.
    pub is_monotonic: Option<bool>,
    /// Its aggregation temporality (`Delta` or `Cumulative`).
    pub aggregation_temporality: Option<String>,
    /// The services of this batch that sent it.
    pub service_ids: Vec<String>,
}

/// Reconciles the catalog with a batch's metrics of `project_id`, as
/// `indexMetricNameServiceNameMap` does. Never fails: a metric that cannot be
/// written is logged, and the next batch tries it again.
pub async fn index_metric_name_service_name_map(
    pool: &PgPool,
    service: &PgService,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: &str,
    metrics: &[MetricTypeEntry],
) {
    let metrics = by_name(metrics);
    let mut misses: Vec<Candidate<'_>> = Vec::new();
    for metric in metrics {
        let fence_key = fence_key(project_id, &metric.name, &metric.service_ids);
        let fingerprint = fingerprint(metric);
        let memo = FENCE_MEMO.lock().get(&fence_key, Instant::now());
        if memo.as_deref() == Some(fingerprint.as_str()) {
            continue;
        }
        misses.push(Candidate {
            metric,
            fence_key,
            fingerprint,
            ttl_seconds: with_jitter(METRIC_TYPE_FENCE_TTL_SECONDS),
        });
    }
    if misses.is_empty() {
        return;
    }

    let changed = should_index(valkey, &misses).await;
    let mut failed: Vec<String> = Vec::new();
    for (candidate, changed) in misses.iter().zip(changed) {
        if !changed {
            continue;
        }
        let reconciled = reconcile(pool, service, valkey, project_id, candidate.metric).await;
        if let Err(err) = reconciled {
            FENCE_MEMO.lock().delete(&candidate.fence_key);
            failed.push(candidate.fence_key.clone());
            tracing::warn!(
                "TelemetryUtil.indexMetricNameServiceNameMap: failed to reconcile metric \"{}\": {err}",
                candidate.metric.name
            );
        }
    }
    if !failed.is_empty() {
        clear_fences(valkey, &failed).await;
    }
}

/// Drops every fence this process keeps in its memo. For tests.
#[cfg(any(test, feature = "testkit"))]
pub fn clear_fence_memo() {
    FENCE_MEMO.lock().clear();
}

/// The Valkey key of a metric's fence, before its namespace:
/// `metric-type:<project>:<name>:<sha1 of the sorted services>`.
pub fn fence_key(project_id: &str, metric_name: &str, service_ids: &[String]) -> String {
    let mut services: Vec<&str> = service_ids.iter().map(String::as_str).collect();
    services.sort_unstable();
    format!(
        "metric-type:{project_id}:{metric_name}:{}",
        sha1_hex(&services.join(","))
    )
}

/// The fingerprint of a metric's scalars, as Node hashes them: the SHA-1 of
/// `JSON.stringify({ description, unit, isMonotonic, aggregationTemporality })`,
/// each `null` when absent.
pub fn fingerprint(metric: &MetricTypeEntry) -> String {
    let text = |value: &Option<String>| value.as_deref().map_or(Value::Null, |v| json!(v));
    let scalars = format!(
        "{{\"description\":{},\"unit\":{},\"isMonotonic\":{},\"aggregationTemporality\":{}}}",
        text(&metric.description),
        text(&metric.unit),
        metric.is_monotonic.map_or(Value::Null, Value::Bool),
        text(&metric.aggregation_temporality),
    );
    sha1_hex(&scalars)
}

/// `GlobalCache.withJitter`: `seconds` lengthened by up to a quarter, rounded up.
pub fn with_jitter(seconds: u64) -> u64 {
    if seconds == 0 {
        return seconds;
    }
    (seconds as f64 * (1.0 + rand::random::<f64>() * 0.25)).ceil() as u64
}

struct Candidate<'a> {
    metric: &'a MetricTypeEntry,
    fence_key: String,
    fingerprint: String,
    ttl_seconds: u64,
}

// The batch's metrics by name, each once, as a JS object keeps them: a name
// given again keeps its first place and takes the later entry.
fn by_name(metrics: &[MetricTypeEntry]) -> Vec<&MetricTypeEntry> {
    let mut places: HashMap<&str, usize> = HashMap::with_capacity(metrics.len());
    let mut kept: Vec<&MetricTypeEntry> = Vec::with_capacity(metrics.len());
    for metric in metrics {
        match places.get(metric.name.as_str()) {
            Some(&place) => kept[place] = metric,
            None => {
                places.insert(&metric.name, kept.len());
                kept.push(metric);
            }
        }
    }
    kept
}

fn sha1_hex(text: &str) -> String {
    hex::encode(Sha1::digest(text.as_bytes()))
}

// Which candidates changed, by one pipelined compare-and-claim, the memo
// written for every one. What the memo of a server without Valkey does not hold
// has changed; when Valkey fails, every one has, and none is remembered.
async fn should_index(
    valkey: Option<&ValkeyCacheBackend>,
    candidates: &[Candidate<'_>],
) -> Vec<bool> {
    let claimed = match valkey {
        Some(valkey) => set_strings_if_changed(valkey.client(), candidates).await,
        None => Some(vec![true; candidates.len()]),
    };
    let Some(changed) = claimed else {
        return vec![true; candidates.len()];
    };
    let now = Instant::now();
    let mut memo = FENCE_MEMO.lock();
    for candidate in candidates {
        memo.set(
            &candidate.fence_key,
            candidate.fingerprint.clone(),
            Duration::from_secs(METRIC_TYPE_FENCE_TTL_SECONDS),
            now,
        );
    }
    changed
}

// `GlobalCache.setStringsIfChanged`: one EVAL for one candidate, a pipeline
// of them for more. `None` when Valkey is not connected or any of them fails.
async fn set_strings_if_changed(
    client: &Client,
    candidates: &[Candidate<'_>],
) -> Option<Vec<bool>> {
    if !client.is_connected() {
        return None;
    }
    if let [only] = candidates {
        let (key, fingerprint, ttl) = fence_claim(only);
        let set: i64 = client
            .eval(
                SET_STRING_IF_CHANGED_SCRIPT,
                vec![key],
                vec![fingerprint, ttl],
            )
            .await
            .ok()?;
        return Some(vec![set == 1]);
    }
    let pipeline = client.pipeline();
    for candidate in candidates {
        let (key, fingerprint, ttl) = fence_claim(candidate);
        let cmd = CustomCommand::new_static(
            "EVAL",
            ClusterHash::Custom(fred::util::redis_keyslot(key.as_bytes())),
            false,
        );
        let () = pipeline
            .custom(
                cmd,
                vec![
                    SET_STRING_IF_CHANGED_SCRIPT.to_string(),
                    "1".to_string(),
                    key,
                    fingerprint,
                    ttl,
                ],
            )
            .await
            .ok()?;
    }
    let mut changed = Vec::with_capacity(candidates.len());
    for result in pipeline.try_all::<i64>().await {
        changed.push(result.ok()? == 1);
    }
    Some(changed)
}

// A candidate's EVAL key, fingerprint, and TTL.
fn fence_claim(candidate: &Candidate<'_>) -> (String, String, String) {
    (
        format!("{METRIC_TYPE_FENCE_NAMESPACE}-{}", candidate.fence_key),
        candidate.fingerprint.clone(),
        candidate.ttl_seconds.to_string(),
    )
}

// Releases fences whose reconcile failed: from the memo, and from Valkey as
// best it can (`GlobalCache.deleteKeys`: one DEL each, pipelined).
async fn clear_fences(valkey: Option<&ValkeyCacheBackend>, fence_keys: &[String]) {
    {
        let mut memo = FENCE_MEMO.lock();
        for fence_key in fence_keys {
            memo.delete(fence_key);
        }
    }
    let Some(client) = valkey
        .map(ValkeyCacheBackend::client)
        .filter(|c| c.is_connected())
    else {
        return;
    };
    let pipeline = client.pipeline();
    for fence_key in fence_keys {
        let _: Result<(), FredError> = pipeline
            .del(format!("{METRIC_TYPE_FENCE_NAMESPACE}-{fence_key}"))
            .await;
    }
    let _ = pipeline.try_all::<i64>().await;
}

// The row of a metric, as the reconcile reads it.
struct StoredMetricType {
    id: String,
    description: Option<String>,
    unit: Option<String>,
    is_monotonic: Option<bool>,
    aggregation_temporality: Option<String>,
    service_ids: Vec<String>,
}

#[derive(Debug)]
enum CatalogError {
    Database(sqlx::Error),
    Create(String),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(err) => write!(f, "{err}"),
            Self::Create(message) => write!(f, "{message}"),
        }
    }
}

impl From<sqlx::Error> for CatalogError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err)
    }
}

async fn reconcile(
    pool: &PgPool,
    service: &PgService,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: &str,
    metric: &MetricTypeEntry,
) -> Result<(), CatalogError> {
    if let Some(stored) = find_metric_type(pool, project_id, &metric.name).await? {
        return update_existing(pool, metric, &stored).await;
    }
    let Err(create_error) = create_metric_type(service, valkey, project_id, metric).await else {
        return Ok(());
    };
    // Two batches can both find no row and both create it: a row now means
    // the other won, and is reconciled against; none means the create failed.
    let Some(winner) = find_metric_type(pool, project_id, &metric.name).await? else {
        return Err(create_error);
    };
    tracing::debug!(
        "TelemetryUtil: create raced for metric \"{}\" (concurrent insert); reconciling against the winning row.",
        metric.name
    );
    update_existing(pool, metric, &winner).await
}

type MetricTypeRow = (
    String,
    Option<String>,
    Option<String>,
    Option<bool>,
    Option<String>,
);

async fn find_metric_type(
    pool: &PgPool,
    project_id: &str,
    name: &str,
) -> Result<Option<StoredMetricType>, sqlx::Error> {
    let row: Option<MetricTypeRow> =
        sqlx::query_as(
            r#"SELECT "_id"::text, "description", "unit", "isMonotonic", "aggregationTemporality" FROM "MetricType" WHERE "projectId" = $1::uuid AND "name" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .bind(name)
        .fetch_optional(pool)
        .await?;
    let Some((id, description, unit, is_monotonic, aggregation_temporality)) = row else {
        return Ok(None);
    };
    let service_ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT j."serviceId"::text FROM "MetricTypeService" j JOIN "Service" s ON s."_id" = j."serviceId" AND s."deletedAt" IS NULL WHERE j."metricTypeId" = $1::uuid"#,
    )
    .bind(&id)
    .fetch_all(pool)
    .await?;
    Ok(Some(StoredMetricType {
        id,
        description,
        unit,
        is_monotonic,
        aggregation_temporality,
        service_ids,
    }))
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

// A scalar the batch says and the row does not hold, written in one hook-free
// UPDATE (`updateColumnsByIdWithoutHooks`); the batch's services the row does
// not have, added (`attachServices`).
async fn update_existing(
    pool: &PgPool,
    metric: &MetricTypeEntry,
    stored: &StoredMetricType,
) -> Result<(), CatalogError> {
    // Absent, or empty, is "this producer didn't say", never "clear it".
    let description = non_empty(&metric.description)
        .filter(|description| stored.description.as_deref().unwrap_or_default() != *description);
    // A "%" a container stats receiver set stays when another producer says "1".
    let unit = non_empty(&metric.unit).filter(|unit| {
        stored.unit.as_deref().unwrap_or_default() != *unit
            && !keeps_stored_percent_unit(&metric.name, stored.unit.as_deref(), Some(unit))
    });
    // Counter semantics count when the batch says them, whatever they are.
    let is_monotonic = metric
        .is_monotonic
        .filter(|incoming| stored.is_monotonic != Some(*incoming));
    let temporality = metric
        .aggregation_temporality
        .as_deref()
        .filter(|incoming| stored.aggregation_temporality.as_deref() != Some(*incoming));

    if description.is_some() || unit.is_some() || is_monotonic.is_some() || temporality.is_some() {
        let mut update = QueryBuilder::<Postgres>::new(r#"UPDATE "MetricType" SET "#);
        let mut sets = update.separated(", ");
        if let Some(description) = description {
            sets.push(r#""description" = "#)
                .push_bind_unseparated(description);
        }
        if let Some(unit) = unit {
            sets.push(r#""unit" = "#).push_bind_unseparated(unit);
        }
        if let Some(is_monotonic) = is_monotonic {
            sets.push(r#""isMonotonic" = "#)
                .push_bind_unseparated(is_monotonic);
        }
        if let Some(temporality) = temporality {
            sets.push(r#""aggregationTemporality" = "#)
                .push_bind_unseparated(temporality);
        }
        sets.push(r#""updatedAt" = CURRENT_TIMESTAMP"#);
        update
            .push(r#" WHERE "_id" = "#)
            .push_bind(&stored.id)
            .push("::uuid");
        update.build().execute(pool).await?;
    }

    let to_attach: Vec<&str> = metric
        .service_ids
        .iter()
        .map(String::as_str)
        .filter(|id| !stored.service_ids.iter().any(|held| held == id))
        .collect();
    if !to_attach.is_empty() {
        attach_services(pool, &stored.id, &to_attach).await?;
    }
    Ok(())
}

// `MetricTypeService.attachServices`: each service once, sorted, so
// concurrent inserts of overlapping sets lock in one order; an association
// already there is left as it is.
async fn attach_services(
    pool: &PgPool,
    metric_type_id: &str,
    service_ids: &[&str],
) -> Result<(), sqlx::Error> {
    let mut ids: Vec<&str> = service_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    sqlx::query(
        r#"INSERT INTO "MetricTypeService" ("metricTypeId", "serviceId") SELECT $1::uuid, unnest($2::uuid[]) ON CONFLICT DO NOTHING"#,
    )
    .bind(metric_type_id)
    .bind(&ids)
    .execute(pool)
    .await?;
    Ok(())
}

// `MetricTypeService.create` of the batch's metric, as root: through the
// service, then the project's catalog generation moved on, as Node's
// `onCreateSuccess` moves it.
async fn create_metric_type(
    service: &PgService,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: &str,
    metric: &MetricTypeEntry,
) -> Result<(), CatalogError> {
    let table = find_table("MetricType")
        .ok_or_else(|| CatalogError::Create("the schema has no table MetricType".to_string()))?;
    let mut row = Map::new();
    row.insert("name".to_string(), json!(metric.name));
    row.insert(
        "description".to_string(),
        json!(metric.description.as_deref().unwrap_or_default()),
    );
    row.insert(
        "unit".to_string(),
        json!(metric.unit.as_deref().unwrap_or_default()),
    );
    if let Some(is_monotonic) = metric.is_monotonic {
        row.insert("isMonotonic".to_string(), json!(is_monotonic));
    }
    if let Some(temporality) = &metric.aggregation_temporality {
        row.insert("aggregationTemporality".to_string(), json!(temporality));
    }
    row.insert("projectId".to_string(), json!(project_id));
    let services: Vec<Value> = metric
        .service_ids
        .iter()
        .map(|id| json!({ "_id": id }))
        .collect();
    row.insert("services".to_string(), Value::Array(services));
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|err| CatalogError::Create(err.to_string()))?;

    let cache = valkey.map(|valkey| Arc::new(valkey.clone()));
    let generations = CacheGenerations::new(
        METRIC_TYPE_CATALOG_GENERATION_NAMESPACE,
        "metric type catalog",
        METRIC_TYPE_CATALOG_GENERATION_TTL,
        cache
            .clone()
            .map(|cache| cache as Arc<dyn ou_cache::CacheBackend>),
        cache.map(|cache| cache as Arc<dyn ou_cache::PubSubBackend>),
        Arc::new(SystemClock),
    );
    generations.bump(&[project_id.to_lowercase()]).await;
    Ok(())
}
