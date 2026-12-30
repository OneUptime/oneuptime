//! Which services read and write each table, from their database spans (Node's
//! `TableUsageDiscovery.ts` at `9d77202ce4e`).
//!
//! Every fifteen minutes, for each project whose databases Data Observability reads, the last hour
//! of client spans to a database is grouped by service, database, table and operation, each group is
//! tied to a table ([`super::table_usage_matching`]), and the result is kept as `DataAssetUsage`
//! rows: one per table, service and way. A row not seen for [`USAGE_RETENTION_IN_DAYS`] days is
//! dropped.
//!
//! The hour is read a quarter at a time, each quarter once: a run reads the quarter that ended last,
//! and takes the three before it as the runs before kept them. Only the granules holding a span that
//! names a database system are read, and a row a run finds as it was is not written again.

use super::asset_facts::{note_observed_read, ReadState};
use super::database_agents::read_target;
use super::table_usage_matching::{
    AccessKind, SpanCalls, UsageAsset, UsageCatalog, UsageMatch, UsageStore,
};
use chrono::{DateTime, Duration, NaiveDateTime, SecondsFormat, Timelike, Utc};
use ou_cache::CacheBackend;
use ou_database_agent::js::{js_trim, utf16_len, utf16_prefix};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// How long a usage not seen again is kept.
pub const USAGE_RETENTION_IN_DAYS: i64 = 30;
/// The part of the hour one read covers: the schedule's interval.
const SLICE: Duration = Duration::minutes(15);
/// How long after a quarter ends it is read: its spans must have come in by then, as it is read
/// once.
const SLICE_LAG: Duration = Duration::minutes(5);
/// The quarters a run counts.
const SLICES: i32 = 4;
/// Where a quarter's groups are kept, and for how long.
const SLICE_CACHE_NAMESPACE: &str = "table-usage-slice";
const SLICE_KEPT_FOR: std::time::Duration = std::time::Duration::from_secs(75 * 60);
/// The most a kept quarter may take, as text: the cache holds the queues too.
const MAX_KEPT_SLICE_LENGTH: usize = 1024 * 1024;
/// The most span groups one read hands back.
const MAX_USAGE_ROWS: usize = 10_000;
/// The most usage rows one project keeps.
const MAX_USAGES_PER_PROJECT: usize = 20_000;
/// The most usage rows one statement writes.
const USAGE_WRITE_BATCH_SIZE: usize = 2_000;
/// The most tables one statement notes the reads of.
const NOTE_READS_PAGE_SIZE: usize = 500;
const MAX_STORES_PER_PROJECT: i64 = 1_000;
const MAX_ASSETS_PER_PROJECT: i64 = 50_000;
const MAX_SERVICE_NAME_LENGTH: usize = 100;
/// The most distinct operations remembered for one service and one table.
const MAX_OPERATIONS_PER_USAGE: usize = 10;
/// A usage's busiest endpoints that are kept, and how long a route may be.
const MAX_ENDPOINTS_PER_USAGE: usize = 10;
const MAX_ENDPOINT_LENGTH: usize = 200;

/// What a client span says about one call, as the reads below group it (`usageColumns`).
pub(crate) const USAGE_COLUMNS: &str = "primaryEntityId AS serviceId, \
 lower(multiIf(attributes['db.system.name'] != '', attributes['db.system.name'], attributes['db.system'])) AS dbSystem, \
 multiIf(attributes['db.namespace'] != '', attributes['db.namespace'], attributes['db.name']) AS dbNamespace, \
 multiIf(attributes['server.address'] != '', attributes['server.address'], attributes['net.peer.name']) AS serverAddress, \
 multiIf(attributes['db.collection.name'] != '', attributes['db.collection.name'], attributes['db.sql.table'] != '', attributes['db.sql.table'], attributes['db.mongodb.collection'] != '', attributes['db.mongodb.collection'], match(ifNull(name, ''), '^(?i)(SELECT|INSERT|UPDATE|DELETE|MERGE|UPSERT|COPY|TRUNCATE) [^ ]+$'), splitByChar(' ', ifNull(name, ''))[2], '') AS collection, \
 multiIf(attributes['db.operation.name'] != '', attributes['db.operation.name'], attributes['db.operation'] != '', attributes['db.operation'], splitByChar(' ', ifNull(name, ''))[1]) AS operation";

/// The granules holding a span that names a database system
/// (`granulesWithAnyAttributeKey(DATABASE_SYSTEM_ATTRIBUTES)`).
pub(crate) const NAMES_A_DATABASE: &str =
    "indexHint(hasAny(attributeKeys, ['db.system.name', 'db.system']))";

/// The hour a run's counts cover, as the quarters it is read in (`TableUsageWindow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageWindow {
    /// Each quarter: since, and until.
    pub slices: Vec<(DateTime<Utc>, DateTime<Utc>)>,
}

impl UsageWindow {
    /// `getTableUsageWindow`: the hour a run at `now` counts - the four quarters, on the clock's
    /// quarter hours, that ended at least five minutes ago.
    pub fn at(now: DateTime<Utc>) -> Self {
        let slice = SLICE.num_milliseconds();
        let end = (now - SLICE_LAG).timestamp_millis().div_euclid(slice) * slice;
        let until = DateTime::from_timestamp_millis(end).unwrap_or(now);
        Self {
            slices: (0..SLICES)
                .rev()
                .map(|index| (until - SLICE * (index + 1), until - SLICE * index))
                .collect(),
        }
    }

    fn since(&self) -> DateTime<Utc> {
        self.slices.first().map(|slice| slice.0).unwrap_or_default()
    }

    fn until(&self) -> DateTime<Utc> {
        self.slices.last().map(|slice| slice.1).unwrap_or_default()
    }

    /// `isEndpointsRun`: whether a run counting this hour also reads the endpoints and the services
    /// that call a model - once an hour, by the run whose hour ends on the hour.
    pub fn reads_endpoints(&self) -> bool {
        self.until().minute() == 0
    }
}

/// One table, service and way, from every span group that says so (`UsageDraft`).
#[derive(Debug, Clone)]
struct Draft {
    data_store_id: Uuid,
    operations: Vec<String>,
    call_count: i64,
    error_count: i64,
    last_seen_at: DateTime<Utc>,
    /// Calls by endpoint, when this run read them.
    endpoints: Option<BTreeMap<String, i64>>,
    is_ai_app: bool,
}

type Drafts = BTreeMap<(Uuid, Uuid, AccessKind), Draft>;

/// A span group read back (`SpanTableUsageRow`).
struct Group {
    service_id: Uuid,
    calls: SpanCalls,
    call_count: i64,
    error_count: i64,
    last_seen_at: DateTime<Utc>,
}

/// `readClickhouseDate`: ClickHouse's `YYYY-MM-DD hh:mm:ss.ffffff`, in UTC.
pub(crate) fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = js_trim(value?.as_str()?);
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .and_then(|at| DateTime::from_timestamp_millis(at.and_utc().timestamp_millis()))
}

impl Group {
    fn read(row: &Value) -> Option<Self> {
        let text = |key: &str| {
            row.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        // ClickHouse hands a UInt64 back as text.
        let count = |key: &str| {
            let value = row.get(key);
            value
                .and_then(Value::as_i64)
                .or_else(|| value?.as_str()?.parse().ok())
                .unwrap_or(0)
                .max(0)
        };
        Some(Self {
            service_id: Uuid::parse_str(&text("serviceId")).ok()?,
            last_seen_at: read_date(row.get("lastSeenAt"))?,
            calls: SpanCalls {
                db_system: text("dbSystem"),
                db_namespace: text("dbNamespace"),
                server_address: text("serverAddress"),
                collection: text("collection"),
                operation: text("operation"),
            },
            call_count: count("callCount"),
            error_count: count("errorCount"),
        })
    }

    fn key(&self, found: &UsageMatch) -> (Uuid, Uuid, AccessKind) {
        (found.data_asset_id, self.service_id, found.access)
    }
}

/// `addUsageMatch`.
fn add(drafts: &mut Drafts, group: &Group, found: UsageMatch) {
    let draft = drafts.entry(group.key(&found)).or_insert_with(|| Draft {
        data_store_id: found.data_store_id,
        operations: Vec::new(),
        call_count: 0,
        error_count: 0,
        last_seen_at: group.last_seen_at,
        endpoints: None,
        is_ai_app: false,
    });
    if !draft.operations.contains(&found.operation)
        && draft.operations.len() < MAX_OPERATIONS_PER_USAGE
    {
        draft.operations.push(found.operation);
    }
    draft.call_count += group.call_count;
    draft.error_count += group.error_count;
    draft.last_seen_at = draft.last_seen_at.max(group.last_seen_at);
}

/// `getTopEndpoints`: a usage's busiest endpoints, most calls first.
fn top_endpoints(calls: &BTreeMap<String, i64>) -> Vec<String> {
    let mut calls: Vec<(&String, &i64)> = calls.iter().collect();
    // Of two as busy, the first by name.
    calls.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    calls
        .into_iter()
        .take(MAX_ENDPOINTS_PER_USAGE)
        .map(|(route, _)| utf16_prefix(route, MAX_ENDPOINT_LENGTH).to_string())
        .collect()
}

/// Where the discovery reads and writes.
#[derive(Clone)]
pub struct TableUsageDiscovery {
    /// The primary database.
    pub pool: PgPool,
    /// The spans.
    pub clickhouse: ClickHouseClient,
    /// The shared cache, where each quarter is kept for the runs after.
    pub cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for TableUsageDiscovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TableUsageDiscovery")
            .field("cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

/// `getProjectIds`: the projects with a database whose collection named its database.
pub async fn projects_to_discover(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "DataStore"
           WHERE "isArchived" = false AND "isTableHealthEnabled" = true
             AND "tableHealthTarget" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await
}

impl TableUsageDiscovery {
    /// `discoverProject`: the project's usages as the hour before `now` says them. How many tables
    /// are used, by service and way.
    pub async fn discover_project(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<usize, String> {
        let failed = |error: sqlx::Error| error.to_string();
        let catalog = self.read_catalog(project_id).await.map_err(failed)?;
        if catalog.is_empty() {
            return Ok(0);
        }
        let window = UsageWindow::at(now);
        let mut drafts = Drafts::new();
        for group in self.read_groups(project_id, &window).await? {
            if let Some(found) = catalog.match_calls(&group.calls) {
                add(&mut drafts, &group, found);
            }
        }
        if window.reads_endpoints() {
            // Extra to the calls: a run that cannot read them keeps what is known.
            if let Err(error) = self.read_ai_apps(project_id, &window, &mut drafts).await {
                tracing::error!("Data Observability: could not read which services of project {project_id} call a model: {error}");
            }
            if let Err(error) = self
                .read_endpoints(project_id, &window, &catalog, &mut drafts)
                .await
            {
                tracing::error!("Data Observability: could not read which endpoints use the tables of project {project_id}: {error}");
            }
        }
        self.write(project_id, &drafts, now).await.map_err(failed)?;
        Ok(drafts.len())
    }

    async fn read_catalog(&self, project_id: Uuid) -> Result<UsageCatalog, sqlx::Error> {
        let stores: Vec<(Uuid, String, Option<Value>)> = sqlx::query_as(
            r#"SELECT "_id", "kind", "tableHealthTarget" FROM "DataStore"
               WHERE "projectId" = $1 AND "isArchived" = false AND "isTableHealthEnabled" = true
                 AND "kind" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&DATA_OBSERVABILITY_KINDS[..])
        .bind(MAX_STORES_PER_PROJECT)
        .fetch_all(&self.pool)
        .await?;
        let stores: Vec<UsageStore> = stores
            .into_iter()
            .filter_map(|(id, kind, target)| {
                let target = read_target(target.as_ref())?;
                Some(UsageStore {
                    id,
                    kind,
                    database_name: target.database_name,
                    server_address: target.host,
                })
            })
            .collect();
        if stores.is_empty() {
            return Ok(UsageCatalog::default());
        }
        let assets: Vec<(Uuid, Uuid, Option<String>, String)> = sqlx::query_as(
            r#"SELECT "_id", "dataStoreId", "schemaName", "name" FROM "DataAsset"
               WHERE "projectId" = $1 AND "isDropped" = false AND "dataStoreId" IS NOT NULL
                 AND "name" <> '' AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT $2"#,
        )
        .bind(project_id)
        .bind(MAX_ASSETS_PER_PROJECT)
        .fetch_all(&self.pool)
        .await?;
        let assets = assets
            .into_iter()
            .map(|(id, data_store_id, schema_name, name)| UsageAsset {
                id,
                data_store_id,
                schema_name: schema_name.unwrap_or_default(),
                name,
            })
            .collect();
        Ok(UsageCatalog::new(stores, assets))
    }

    async fn query(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_json_values(statement, &QuerySettings::background())
            .await
            .map_err(|error| error.to_string())
    }

    /// `readSpanRows`: the hour's span groups, a quarter at a time - one a run before read is taken
    /// as that run kept it; the rest are read, and kept for the runs after. One that cannot be read
    /// fails the run.
    async fn read_groups(
        &self,
        project_id: Uuid,
        window: &UsageWindow,
    ) -> Result<Vec<Group>, String> {
        let mut groups = Vec::new();
        for (since, until) in &window.slices {
            let key = format!(
                "{SLICE_CACHE_NAMESPACE}:{project_id}-{}",
                since.to_rfc3339_opts(SecondsFormat::Millis, true)
            );
            let rows = match self.kept_slice(&key).await {
                Some(rows) => rows,
                None => {
                    let rows = self
                        .query(&calls_statement(project_id, *since, *until))
                        .await?;
                    self.keep_slice(&key, &rows).await;
                    rows
                }
            };
            groups.extend(rows.iter().filter_map(Group::read));
        }
        Ok(groups)
    }

    async fn kept_slice(&self, key: &str) -> Option<Vec<Value>> {
        match self.cache.as_ref()?.get(key).await {
            Ok(kept) => serde_json::from_str(&kept?).ok(),
            Err(error) => {
                tracing::debug!("Data Observability: the table usage kept from earlier runs could not be read; the hour is read again: {error}");
                None
            }
        }
    }

    /// A quarter's groups, kept for the runs after: best effort, as they can be read again.
    async fn keep_slice(&self, key: &str, rows: &[Value]) {
        let (Some(cache), Ok(kept)) = (self.cache.as_ref(), serde_json::to_string(rows)) else {
            return;
        };
        if utf16_len(&kept) > MAX_KEPT_SLICE_LENGTH {
            return;
        }
        if let Err(error) = cache.set(key, kept, SLICE_KEPT_FOR).await {
            tracing::debug!("Data Observability: a quarter of table usage could not be kept; the next run reads it again: {error}");
        }
    }

    /// The services that call a model: one reading a table is an AI app that depends on it.
    async fn read_ai_apps(
        &self,
        project_id: Uuid,
        window: &UsageWindow,
        drafts: &mut Drafts,
    ) -> Result<(), String> {
        let mut statement = Statement::from_sql(
            "SELECT DISTINCT primaryEntityId AS serviceId FROM SpanItemV3 WHERE projectId = ",
        );
        statement.push_param(ChParamType::String, project_id.to_string());
        statement.push_sql(" AND isLlmSpan = 1");
        push_window(&mut statement, window.since(), window.until());
        statement.push_sql(&format!(" LIMIT {MAX_USAGE_ROWS}"));
        let callers: HashSet<Uuid> = self
            .query(&statement)
            .await?
            .iter()
            .filter_map(|row| Uuid::parse_str(row.get("serviceId")?.as_str()?).ok())
            .collect();
        for ((_, service_id, _), draft) in drafts.iter_mut() {
            draft.is_ai_app |= callers.contains(service_id);
        }
        Ok(())
    }

    /// Which endpoints make those calls: each client span tied to the server span of the same
    /// service and trace, for its route.
    async fn read_endpoints(
        &self,
        project_id: Uuid,
        window: &UsageWindow,
        catalog: &UsageCatalog,
        drafts: &mut Drafts,
    ) -> Result<(), String> {
        let rows = self
            .query(&endpoints_statement(
                project_id,
                window.since(),
                window.until(),
            ))
            .await?;
        for row in &rows {
            let route = js_trim(row.get("route").and_then(Value::as_str).unwrap_or_default());
            let Some(group) = Group::read(row).filter(|_| !route.is_empty()) else {
                continue;
            };
            let Some(found) = catalog.match_calls(&group.calls) else {
                continue;
            };
            if let Some(draft) = drafts.get_mut(&group.key(&found)) {
                *draft
                    .endpoints
                    .get_or_insert_default()
                    .entry(route.to_string())
                    .or_default() += group.call_count;
            }
        }
        Ok(())
    }

    async fn write(
        &self,
        project_id: Uuid,
        drafts: &Drafts,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let kept: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
            r#"SELECT "dataAssetId", "serviceId", "accessKind" FROM "DataAssetUsage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT $2"#,
        )
        .bind(project_id)
        .bind(i64::try_from(MAX_USAGES_PER_PROJECT).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let mut count = kept.len();
        let kept: HashSet<(Uuid, Uuid, String)> = kept.into_iter().collect();
        let services: Vec<Uuid> = drafts
            .keys()
            .map(|(_, service_id, _)| *service_id)
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        // Services that no longer exist make no row.
        let names: HashMap<Uuid, String> = sqlx::query_as::<_, (Uuid, Option<String>)>(
            r#"SELECT "_id", "name" FROM "Service"
               WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(&services)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|(id, name)| (id, name.unwrap_or_default()))
        .collect();
        // Every usage the project keeps, and a new one while it keeps fewer than the most.
        let mut rows = Vec::new();
        for ((data_asset_id, service_id, access), draft) in drafts {
            let Some(name) = names.get(service_id) else {
                continue;
            };
            let is_kept =
                kept.contains(&(*data_asset_id, *service_id, access.as_str().to_string()));
            if !is_kept {
                if count >= MAX_USAGES_PER_PROJECT {
                    continue;
                }
                count += 1;
            }
            let name = utf16_prefix(name, MAX_SERVICE_NAME_LENGTH);
            rows.push(UsageRow {
                data_asset_id: *data_asset_id,
                service_id: *service_id,
                service_name: if name.is_empty() { "Service" } else { name }.to_string(),
                access: *access,
                draft,
            });
        }
        for batch in rows.chunks(USAGE_WRITE_BATCH_SIZE) {
            let Err(error) = self.upsert(project_id, batch).await else {
                continue;
            };
            // One row PostgreSQL cannot take would take its whole batch with it.
            tracing::error!("Data Observability: could not write {} table usage(s) of project {project_id} at once; writing them one at a time: {error}", batch.len());
            for row in batch {
                if let Err(error) = self.upsert(project_id, std::slice::from_ref(row)).await {
                    tracing::error!("Data Observability: could not record a table usage in project {project_id}: {error}");
                }
            }
        }
        self.note_reads(project_id, drafts).await?;
        sqlx::query(r#"DELETE FROM "DataAssetUsage" WHERE "projectId" = $1 AND "lastSeenAt" < $2"#)
            .bind(project_id)
            .bind(now - Duration::days(USAGE_RETENTION_IN_DAYS))
            .execute(&self.pool)
            .await
            .map(drop)
    }

    /// `USAGE_UPSERT_SQL`: a usage the project does not keep yet is inserted; one it keeps is
    /// updated only when something it shows changed. The endpoints are written by the run that read
    /// them, and a service seen calling a model stays one.
    async fn upsert(&self, project_id: Uuid, rows: &[UsageRow<'_>]) -> Result<(), sqlx::Error> {
        let column = |of: fn(&UsageRow<'_>) -> Uuid| rows.iter().map(of).collect::<Vec<Uuid>>();
        let text = |of: fn(&UsageRow<'_>) -> String| rows.iter().map(of).collect::<Vec<String>>();
        let count = |value: i64| i32::try_from(value).unwrap_or(i32::MAX);
        let endpoints: Vec<Option<String>> = rows
            .iter()
            .map(|row| {
                let calls = row.draft.endpoints.as_ref()?;
                serde_json::to_string(&top_endpoints(calls)).ok()
            })
            .collect();
        sqlx::query(
            r#"INSERT INTO "DataAssetUsage" AS "usage" ("projectId", "dataAssetId", "dataStoreId", "serviceId", "serviceName", "accessKind", "usageKey", "operations", "callCount", "errorCount", "firstSeenAt", "lastSeenAt", "isAiApp", "endpoints", "version", "createdByActorType")
               SELECT $1::uuid, "draft"."dataAssetId", "draft"."dataStoreId", "draft"."serviceId", "draft"."serviceName", "draft"."accessKind", "draft"."serviceId"::text || ':' || "draft"."accessKind", "draft"."operations"::jsonb, "draft"."callCount", "draft"."errorCount", "draft"."lastSeenAt", "draft"."lastSeenAt", "draft"."isAiApp", "draft"."endpoints"::jsonb, 1, 'System'
               FROM unnest($2::uuid[], $3::uuid[], $4::uuid[], $5::text[], $6::text[], $7::text[], $8::integer[], $9::integer[], $10::timestamptz[], $11::boolean[], $12::text[])
                 AS "draft"("dataAssetId", "dataStoreId", "serviceId", "serviceName", "accessKind", "operations", "callCount", "errorCount", "lastSeenAt", "isAiApp", "endpoints")
               ON CONFLICT ("dataAssetId", "usageKey") DO UPDATE SET
                 "serviceName" = excluded."serviceName",
                 "operations" = excluded."operations",
                 "callCount" = excluded."callCount",
                 "errorCount" = excluded."errorCount",
                 "lastSeenAt" = excluded."lastSeenAt",
                 "endpoints" = COALESCE(excluded."endpoints", "usage"."endpoints"),
                 "isAiApp" = "usage"."isAiApp" OR excluded."isAiApp",
                 "updatedAt" = now()
               WHERE "usage"."projectId" = excluded."projectId"
                 AND ("usage"."serviceName", "usage"."operations", "usage"."callCount", "usage"."errorCount", "usage"."lastSeenAt", "usage"."endpoints", "usage"."isAiApp")
                   IS DISTINCT FROM (excluded."serviceName", excluded."operations", excluded."callCount", excluded."errorCount", excluded."lastSeenAt", COALESCE(excluded."endpoints", "usage"."endpoints"), "usage"."isAiApp" OR excluded."isAiApp")"#,
        )
        .bind(project_id)
        .bind(column(|row| row.data_asset_id))
        .bind(column(|row| row.draft.data_store_id))
        .bind(column(|row| row.service_id))
        .bind(text(|row| row.service_name.clone()))
        .bind(text(|row| row.access.as_str().to_string()))
        .bind(text(|row| {
            serde_json::to_string(&row.draft.operations).unwrap_or_else(|_| "[]".to_string())
        }))
        .bind(rows.iter().map(|row| count(row.draft.call_count)).collect::<Vec<i32>>())
        .bind(rows.iter().map(|row| count(row.draft.error_count)).collect::<Vec<i32>>())
        .bind(rows.iter().map(|row| row.draft.last_seen_at).collect::<Vec<_>>())
        .bind(rows.iter().map(|row| row.draft.is_ai_app).collect::<Vec<bool>>())
        .bind(endpoints)
        .execute(&self.pool)
        .await
        .map(drop)
    }

    /// `noteReads`: a table a service was seen reading was read then, so a table only spans read is
    /// never called unused.
    async fn note_reads(&self, project_id: Uuid, drafts: &Drafts) -> Result<(), sqlx::Error> {
        let mut last_reads: HashMap<Uuid, DateTime<Utc>> = HashMap::new();
        for ((data_asset_id, _, _), draft) in drafts
            .iter()
            .filter(|((_, _, access), _)| *access == AccessKind::Read)
        {
            let last = last_reads
                .entry(*data_asset_id)
                .or_insert(draft.last_seen_at);
            *last = (*last).max(draft.last_seen_at);
        }
        let ids: Vec<Uuid> = last_reads.keys().copied().collect();
        for page in ids.chunks(NOTE_READS_PAGE_SIZE) {
            // A table, when it was last read and since when it is unread.
            type AssetReadRow = (Uuid, Option<DateTime<Utc>>, Option<DateTime<Utc>>);
            let assets: Vec<AssetReadRow> = sqlx::query_as(
                r#"SELECT "_id", "lastReadAt", "unreadSince" FROM "DataAsset"
                       WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(page)
            .fetch_all(&self.pool)
            .await?;
            let noted: Vec<(Uuid, ReadState)> = assets
                .into_iter()
                .filter_map(|(id, last_read_at, unread_since)| {
                    let state = ReadState {
                        read_count: None,
                        last_read_at,
                        unread_since,
                    };
                    let (state, is_changed) = note_observed_read(state, *last_reads.get(&id)?);
                    is_changed.then_some((id, state))
                })
                .collect();
            if noted.is_empty() {
                continue;
            }
            sqlx::query(
                r#"UPDATE "DataAsset" AS "asset"
                   SET "lastReadAt" = "noted"."lastReadAt", "unreadSince" = "noted"."unreadSince",
                       "updatedAt" = CURRENT_TIMESTAMP
                   FROM unnest($2::uuid[], $3::timestamptz[], $4::timestamptz[])
                     AS "noted"("dataAssetId", "lastReadAt", "unreadSince")
                   WHERE "asset"."_id" = "noted"."dataAssetId" AND "asset"."projectId" = $1
                     AND "asset"."deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(noted.iter().map(|(id, _)| *id).collect::<Vec<Uuid>>())
            .bind(
                noted
                    .iter()
                    .map(|(_, state)| state.last_read_at)
                    .collect::<Vec<_>>(),
            )
            .bind(
                noted
                    .iter()
                    .map(|(_, state)| state.unread_since)
                    .collect::<Vec<_>>(),
            )
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }
}

/// One usage row as a run writes it.
struct UsageRow<'a> {
    data_asset_id: Uuid,
    service_id: Uuid,
    service_name: String,
    access: AccessKind,
    draft: &'a Draft,
}

pub(crate) fn push_window(statement: &mut Statement, since: DateTime<Utc>, until: DateTime<Utc>) {
    for (bound, at) in [(" AND startTime >= ", since), (" AND startTime < ", until)] {
        statement.push_sql(bound);
        statement.push_param(
            ChParamType::DateTime64,
            ou_db_ch::format_clickhouse_datetime64(at),
        );
    }
}

/// `buildTableUsageStatement`: a project's client spans to a database in a quarter, grouped.
fn calls_statement(project_id: Uuid, since: DateTime<Utc>, until: DateTime<Utc>) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT serviceId, dbSystem, dbNamespace, serverAddress, collection, operation, \
         count() AS callCount, countIf(statusCode = 2) AS errorCount, max(startTime) AS lastSeenAt \
         FROM (SELECT {USAGE_COLUMNS}, statusCode, startTime FROM SpanItemV3 WHERE projectId = "
    ));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(
        " AND assumeNotNull(primaryEntityType) = 'OpenTelemetry' AND kind = 'SPAN_KIND_CLIENT'",
    );
    push_window(&mut statement, since, until);
    statement.push_sql(&format!(
        " AND {NAMES_A_DATABASE}) WHERE dbSystem != '' AND collection != '' \
         GROUP BY serviceId, dbSystem, dbNamespace, serverAddress, collection, operation \
         ORDER BY callCount DESC LIMIT {MAX_USAGE_ROWS}"
    ));
    statement
}

/// `buildTableUsageEndpointsStatement`: each call tied to the route of its trace's server span
/// in the same service. The server side is one row per trace and service, so a plain join gives
/// every call its route; Node's `ANY INNER JOIN` kept one row per key of both sides in
/// ClickHouse, so only one call of each trace was counted at its endpoint.
fn endpoints_statement(project_id: Uuid, since: DateTime<Utc>, until: DateTime<Utc>) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT c.serviceId AS serviceId, c.dbSystem AS dbSystem, c.dbNamespace AS dbNamespace, \
         c.serverAddress AS serverAddress, c.collection AS collection, c.operation AS operation, \
         s.route AS route, count() AS callCount, 0 AS errorCount, max(c.startTime) AS lastSeenAt \
         FROM (SELECT traceId, startTime, {USAGE_COLUMNS} FROM SpanItemV3 WHERE projectId = "
    ));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND kind = 'SPAN_KIND_CLIENT'");
    push_window(&mut statement, since, until);
    statement.push_sql(&format!(
        " AND {NAMES_A_DATABASE}) c INNER JOIN (SELECT traceId, primaryEntityId AS serviceId, \
         any(attributes['http.route']) AS route FROM SpanItemV3 WHERE projectId = "
    ));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND kind = 'SPAN_KIND_SERVER'");
    push_window(&mut statement, since, until);
    // Only a server span with a route says which endpoint made the call.
    statement.push_sql(&format!(
        " AND indexHint(hasAny(attributeKeys, ['http.route'])) AND attributes['http.route'] != '' \
         GROUP BY traceId, serviceId) s ON c.traceId = s.traceId AND c.serviceId = s.serviceId \
         WHERE c.dbSystem != '' AND c.collection != '' \
         GROUP BY serviceId, dbSystem, dbNamespace, serverAddress, collection, operation, route \
         ORDER BY callCount DESC LIMIT {MAX_USAGE_ROWS}"
    ));
    statement
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn every_run_of_a_quarter_hour_counts_the_same_four_quarters() {
        let window = UsageWindow::at(at("2026-12-17T10:08:30Z"));
        assert_eq!(
            window.slices,
            vec![
                (at("2026-12-17T09:00:00Z"), at("2026-12-17T09:15:00Z")),
                (at("2026-12-17T09:15:00Z"), at("2026-12-17T09:30:00Z")),
                (at("2026-12-17T09:30:00Z"), at("2026-12-17T09:45:00Z")),
                (at("2026-12-17T09:45:00Z"), at("2026-12-17T10:00:00Z")),
            ]
        );
        assert!(window.reads_endpoints());
        assert_eq!(UsageWindow::at(at("2026-12-17T10:05:00Z")), window);
        assert_eq!(UsageWindow::at(at("2026-12-17T10:19:59Z")), window);
        let next = UsageWindow::at(at("2026-12-17T10:20:00Z"));
        assert_eq!(
            next.slices.first().map(|slice| slice.0),
            Some(at("2026-12-17T09:15:00Z"))
        );
        assert!(!next.reads_endpoints());
    }

    #[test]
    fn the_busiest_endpoints_are_kept() {
        let calls = BTreeMap::from([
            ("/b".to_string(), 5),
            ("/a".to_string(), 5),
            ("/c".to_string(), 9),
        ]);
        assert_eq!(top_endpoints(&calls), vec!["/c", "/a", "/b"]);
    }

    #[test]
    fn clickhouses_times_and_counts_are_read() {
        let row = serde_json::json!({
            "serviceId": "11111111-1111-4111-8111-111111111111",
            "lastSeenAt": "2026-12-17 09:14:59.123456000",
            "callCount": "12",
            "errorCount": 1,
        });
        let group = Group::read(&row).map(|group| {
            (
                group.call_count,
                group.error_count,
                group.last_seen_at.to_rfc3339(),
            )
        });
        assert_eq!(
            group,
            Some((12, 1, "2026-12-17T09:14:59.123+00:00".to_string()))
        );
        assert!(Group::read(&serde_json::json!({ "serviceId": "x" })).is_none());
    }
}
