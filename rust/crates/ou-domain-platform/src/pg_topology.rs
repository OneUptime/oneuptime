//! PostgreSQL queries backing `/api/telemetry/topology/*` (`TopologySql.ts` &
//! `TopologyQueries.ts`).
//!
//! Every request runs inside a single `REPEATABLE READ, READ ONLY` transaction
//! with `max_parallel_workers_per_gather = 0` and `jit = off`, matching Node's
//! `TopologyQueries.inReadOnlySnapshot`.

use crate::dashboards_integrations::map_db_error;
use crate::pg_store::{failed, id_of, PgPlatformStore};
use crate::state::StoreResult;
use crate::topology::{
    calls_counted_since, empty_infrastructure_response, empty_sections_json,
    empty_service_map_response, escape_like_term, filter_service_map_string_bag,
    is_flat_infrastructure_type, is_topology_infrastructure_type, iso_ms,
    TopologyCollectionRequest, TopologyCollectionSearchRequest, TopologyConnectionSection,
    TopologyConnectionsPage, TopologyEntityAllTimeConnectionsRequest, TopologyEntityAllTimeRequest,
    TopologyEntityConnectionsRequest, TopologyEntityRequest, TopologyEntityTarget,
    CONTAINER_SPECIFICITY_ENTRIES, ENTITY_CONNECTION_SCAN_LIMIT, ENTITY_DEPENDENCY_ROWS,
    ENTITY_OTHER_ROWS, ENTITY_SOURCE_DISCOVERED, ENTITY_TYPE_SERVICE, INLINE_FLAT_ITEMS_PER_TYPE,
    MAX_INFRASTRUCTURE_NODES, MAX_SERVICE_MAP_DEPENDENCIES, MAX_SERVICE_MAP_ENTITIES,
    NESTABLE_CHILD_TYPES, NESTING_RELATIONSHIP_PRIORITY_ENTRIES, PLACEMENT_RELATIONSHIP_TYPES,
    REL_DEPENDS_ON, SERVICE_MAP_DETAIL_ATTRIBUTE_KEYS, TOPOLOGY_API_FORMAT_VERSION,
    UNDISCOVERED_RESOURCE_LABEL, UNNAMED_RESOURCE_LABEL,
};
use chrono::{DateTime, Utc};
use ou_db_pg::ReadCondition;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{Postgres, QueryBuilder, Row, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The inventory an answer is about: a project's, or what one person reads of it, whose role
/// reaches some of its items.
struct Inventory<'a> {
    project: Uuid,
    /// `None` for every item of the project.
    read: Option<&'a ReadCondition>,
}

impl Inventory<'_> {
    /// Keeps `alias`, an item, to those the answer is about.
    fn push_item_where(&self, qb: &mut QueryBuilder<Postgres>, alias: &str) -> StoreResult<()> {
        let Some(read) = self.read else {
            return Ok(());
        };
        qb.push(" AND ");
        read.push(qb, alias).map_err(map_db_error)
    }

    /// Keeps a link `r` to those whose end `key` is such an item, or no item of the project at
    /// all: an item that is left out takes its links with it.
    fn push_link_where(&self, qb: &mut QueryBuilder<Postgres>, key: &str) -> StoreResult<()> {
        let Some(read) = self.read else {
            return Ok(());
        };
        qb.push(" AND (SELECT COUNT(*) = 0 OR COUNT(*) FILTER (WHERE ");
        read.push(qb, "o").map_err(map_db_error)?;
        qb.push(r#") > 0 FROM "InventoryItem" o WHERE "#);
        push_stored_row_where(qb, "o", self.project);
        qb.push(format!(r#" AND o."entityKey" = r."{key}")"#));
        Ok(())
    }
}

struct WinnerScope {
    project_types: Vec<String>,
    duplicate_keys: Vec<String>,
}

enum EntitySectionWindow {
    Top,
    Page(TopologyConnectionsPage),
}

async fn begin_readonly_snapshot(
    pool: &sqlx::PgPool,
) -> StoreResult<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await.map_err(failed)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
    sqlx::query("SET LOCAL max_parallel_workers_per_gather = 0")
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
    sqlx::query("SET LOCAL jit = off")
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
    Ok(tx)
}

fn push_active_sql(qb: &mut QueryBuilder<Postgres>, alias: &str, range_start: DateTime<Utc>) {
    qb.push(format!(
        r#"CASE WHEN {alias}."source" IS NOT NULL AND {alias}."source" <> '' AND {alias}."source" <> '{ENTITY_SOURCE_DISCOVERED}' THEN TRUE WHEN {alias}."lastSeenAt" IS NULL THEN TRUE ELSE {alias}."lastSeenAt" >= "#
    ));
    qb.push_bind(range_start);
    qb.push(" END");
}

fn push_live_item_where(
    qb: &mut QueryBuilder<Postgres>,
    alias: &str,
    inventory: &Inventory<'_>,
) -> StoreResult<()> {
    push_stored_item_where(qb, alias, inventory)?;
    qb.push(format!(r#" AND {alias}."isArchived" = false"#));
    Ok(())
}

fn push_stored_item_where(
    qb: &mut QueryBuilder<Postgres>,
    alias: &str,
    inventory: &Inventory<'_>,
) -> StoreResult<()> {
    push_stored_row_where(qb, alias, inventory.project);
    inventory.push_item_where(qb, alias)
}

fn push_stored_row_where(qb: &mut QueryBuilder<Postgres>, alias: &str, project_id: Uuid) {
    qb.push(format!(r#"{alias}."projectId" = "#));
    qb.push_bind(project_id);
    qb.push(format!(r#" AND {alias}."deletedAt" IS NULL"#));
}

fn push_in_range_rel_where(
    qb: &mut QueryBuilder<Postgres>,
    alias: &str,
    project_id: Uuid,
    range_start: DateTime<Utc>,
) {
    push_stored_row_where(qb, alias, project_id);
    qb.push(format!(r#" AND {alias}."lastSeenAt" >= "#));
    qb.push_bind(range_start);
}

fn push_winner_filter(
    qb: &mut QueryBuilder<Postgres>,
    alias: &str,
    inventory: &Inventory<'_>,
    winner: &WinnerScope,
) -> StoreResult<()> {
    if winner.duplicate_keys.is_empty() {
        return Ok(());
    }
    qb.push(format!(r#" AND (NOT ({alias}."entityKey" = ANY("#));
    qb.push_bind(winner.duplicate_keys.clone());
    qb.push(r#"::text[])) OR NOT EXISTS (SELECT 1 FROM "InventoryItem" dup WHERE "#);
    push_live_item_where(qb, "dup", inventory)?;
    qb.push(r#" AND dup."entityType" = ANY("#);
    qb.push_bind(winner.project_types.clone());
    qb.push(format!(
        r#"::text[]) AND dup."entityKey" = {alias}."entityKey" AND dup."_id" <> {alias}."_id" AND (dup."createdAt" < {alias}."createdAt" OR (dup."createdAt" = {alias}."createdAt" AND dup."_id" > {alias}."_id"))))"#
    ));
    Ok(())
}

fn push_name_terms_filter(qb: &mut QueryBuilder<Postgres>, alias: &str, name_terms: &[String]) {
    for term in name_terms {
        qb.push(format!(r#" AND {alias}."displayName" ILIKE '%' || "#));
        qb.push_bind(escape_like_term(term));
        qb.push(r#" || '%' ESCAPE '\'"#);
    }
}

fn lean_entity_from_row(row: &PgRow) -> Result<Map<String, Value>, sqlx::Error> {
    let key: String = row.try_get("key")?;
    let entity_type: String = row.try_get("type")?;
    let name: Option<String> = row.try_get("name")?;
    let source: Option<String> = row.try_get("source")?;
    let last_seen_at: Option<i64> = row.try_get("lastSeenAt")?;
    let mut obj = Map::new();
    obj.insert("key".to_string(), Value::String(key));
    obj.insert("type".to_string(), Value::String(entity_type));
    obj.insert("name".to_string(), name.map_or(Value::Null, Value::String));
    obj.insert(
        "source".to_string(),
        Value::String(source.unwrap_or_default()),
    );
    obj.insert("lastSeenAt".to_string(), json!(last_seen_at));
    Ok(obj)
}

fn service_map_entity_from_row(row: &PgRow) -> Result<Value, sqlx::Error> {
    let mut obj = lean_entity_from_row(row)?;
    let desc_val: Option<Value> = row.try_get("descriptiveAttributes")?;
    let ident_val: Option<Value> = row.try_get("identifyingAttributes")?;
    if let Some(desc) = filter_service_map_string_bag(desc_val.as_ref().and_then(Value::as_object))
    {
        obj.insert("descriptiveAttributes".to_string(), Value::Object(desc));
    }
    if let Some(ident) =
        filter_service_map_string_bag(ident_val.as_ref().and_then(Value::as_object))
    {
        obj.insert("identifyingAttributes".to_string(), Value::Object(ident));
    }
    Ok(Value::Object(obj))
}

async fn read_project_types(
    tx: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
) -> StoreResult<Vec<String>> {
    let rows: Vec<String> = sqlx::query_scalar(
        r#"WITH RECURSIVE project_types AS (
               (SELECT i."entityType"
                FROM "InventoryItem" i
                WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                ORDER BY i."entityType"
                LIMIT 1)
               UNION ALL
               SELECT (SELECT i."entityType"
                       FROM "InventoryItem" i
                       WHERE i."projectId" = $1 AND i."deletedAt" IS NULL
                         AND i."entityType" > t."entityType"
                       ORDER BY i."entityType"
                       LIMIT 1)
               FROM project_types t
               WHERE t."entityType" IS NOT NULL
           )
           SELECT pt."entityType" AS "entityType"
           FROM project_types pt
           WHERE pt."entityType" IS NOT NULL"#,
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(failed)?;
    Ok(rows.into_iter().filter(|t| !t.is_empty()).collect())
}

async fn read_winner_scope(
    tx: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    project_types: Vec<String>,
) -> StoreResult<WinnerScope> {
    let mut duplicate_keys: Vec<String> = sqlx::query_scalar(
        r#"SELECT i."entityKey" AS "key"
           FROM "InventoryItem" i
           WHERE i."projectId" = $1 AND i."isArchived" = false AND i."deletedAt" IS NULL
           GROUP BY i."entityKey"
           HAVING COUNT(*) > 1"#,
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(failed)?;
    duplicate_keys.sort();
    Ok(WinnerScope {
        project_types,
        duplicate_keys,
    })
}

/// The services, or, of what they call, the items `callee_keys` that are none.
fn push_service_map_where(
    qb: &mut QueryBuilder<Postgres>,
    inventory: &Inventory<'_>,
    winner: &WinnerScope,
    callee_keys: Option<&[String]>,
) -> StoreResult<()> {
    push_live_item_where(qb, "i", inventory)?;
    if let Some(keys) = callee_keys {
        qb.push(r#" AND i."entityType" = ANY("#);
        qb.push_bind(winner.project_types.clone());
        qb.push(r#"::text[]) AND i."entityKey" = ANY("#);
        qb.push_bind(keys.to_vec());
        qb.push(r#"::text[]) AND i."entityType" <> "#);
    } else {
        qb.push(r#" AND i."entityType" = "#);
    }
    qb.push_bind(ENTITY_TYPE_SERVICE.to_string());
    push_winner_filter(qb, "i", inventory, winner)
}

async fn read_service_map_entities(
    tx: &mut Transaction<'_, Postgres>,
    inventory: &Inventory<'_>,
    winner: &WinnerScope,
    callee_keys: Option<&[String]>,
    cap: usize,
) -> StoreResult<(Vec<PgRow>, usize)> {
    let attr_keys: Vec<String> = SERVICE_MAP_DETAIL_ATTRIBUTE_KEYS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"SELECT i."entityKey" AS "key", i."entityType" AS "type", i."displayName" AS "name", i."source" AS "source", floor(extract(epoch from i."lastSeenAt") * 1000)::bigint AS "lastSeenAt", (SELECT jsonb_object_agg(k.key, i."descriptiveAttributes" -> k.key) FROM unnest("#,
    );
    qb.push_bind(attr_keys.clone());
    qb.push(
        r#"::text[]) AS k(key) WHERE jsonb_typeof(i."descriptiveAttributes" -> k.key) = 'string') AS "descriptiveAttributes", (SELECT jsonb_object_agg(k.key, i."identifyingAttributes" -> k.key) FROM unnest("#,
    );
    qb.push_bind(attr_keys);
    qb.push(
        r#"::text[]) AS k(key) WHERE jsonb_typeof(i."identifyingAttributes" -> k.key) = 'string') AS "identifyingAttributes" FROM "InventoryItem" i WHERE "#,
    );
    push_service_map_where(&mut qb, inventory, winner, callee_keys)?;
    qb.push(r#" ORDER BY i."entityKey" COLLATE "C" ASC LIMIT "#);
    qb.push_bind(i64::try_from(cap + 1).unwrap_or(i64::MAX));

    let mut rows = qb.build().fetch_all(&mut **tx).await.map_err(failed)?;
    if rows.len() <= cap {
        let total = rows.len();
        return Ok((rows, total));
    }
    rows.truncate(cap);

    let mut count_qb: QueryBuilder<Postgres> =
        QueryBuilder::new(r#"SELECT COUNT(*)::int AS "total" FROM "InventoryItem" i WHERE "#);
    push_service_map_where(&mut count_qb, inventory, winner, callee_keys)?;
    let count_row = count_qb
        .build()
        .fetch_one(&mut **tx)
        .await
        .map_err(failed)?;
    let total_i32: i32 = count_row.try_get("total").map_err(failed)?;
    let total = usize::try_from(total_i32).unwrap_or(cap).max(cap);
    Ok((rows, total))
}

/// The calls that the services `service_keys` make, to `callee_keys` where they are given.
fn push_dependencies_where(
    qb: &mut QueryBuilder<Postgres>,
    inventory: &Inventory<'_>,
    range_start: DateTime<Utc>,
    service_keys: &[String],
    callee_keys: Option<&[String]>,
) -> StoreResult<()> {
    push_in_range_rel_where(qb, "r", inventory.project, range_start);
    qb.push(r#" AND r."relationshipType" = "#);
    qb.push_bind(REL_DEPENDS_ON.to_string());
    qb.push(r#" AND r."fromEntityKey" <> r."toEntityKey" AND r."fromEntityKey" = ANY("#);
    qb.push_bind(service_keys.to_vec());
    qb.push("::text[])");
    let Some(callees) = callee_keys else {
        return inventory.push_link_where(qb, "toEntityKey");
    };
    qb.push(r#" AND r."toEntityKey" = ANY("#);
    qb.push_bind(callees.to_vec());
    qb.push("::text[])");
    Ok(())
}

/// The figures of the relationship `r`: what was counted of its calls, or `NULL` when that was
/// before `counted_since`.
fn push_figures(qb: &mut QueryBuilder<Postgres>, counted_since: Option<DateTime<Utc>>) {
    for (index, column) in ["callCount", "errorCount", "avgDurationMs"]
        .iter()
        .enumerate()
    {
        qb.push(if index == 0 { "" } else { ", " });
        if let Some(since) = counted_since {
            qb.push(r#"CASE WHEN r."lastSeenAt" >= "#);
            qb.push_bind(since);
            qb.push(format!(r#" THEN r."{column}" END AS "{column}""#));
        } else {
            qb.push(format!(r#"r."{column}" AS "{column}""#));
        }
    }
}

async fn read_dependencies_capped(
    tx: &mut Transaction<'_, Postgres>,
    inventory: &Inventory<'_>,
    range_start: DateTime<Utc>,
    counted_since: DateTime<Utc>,
    service_keys: &[String],
    callee_keys: Option<&[String]>,
    cap: usize,
) -> StoreResult<(Vec<PgRow>, usize)> {
    let mut qb: QueryBuilder<Postgres> =
        QueryBuilder::new(r#"SELECT r."fromEntityKey" AS "from", r."toEntityKey" AS "to", "#);
    push_figures(&mut qb, Some(counted_since));
    qb.push(r#" FROM "InventoryItemRelationship" r WHERE "#);
    push_dependencies_where(&mut qb, inventory, range_start, service_keys, callee_keys)?;
    qb.push(r#" ORDER BY r."createdAt" DESC, r."_id" ASC LIMIT "#);
    qb.push_bind(i64::try_from(cap + 1).unwrap_or(i64::MAX));

    let mut rows = qb.build().fetch_all(&mut **tx).await.map_err(failed)?;
    if rows.len() <= cap {
        let total = rows.len();
        return Ok((rows, total));
    }
    rows.truncate(cap);

    let mut count_qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"SELECT COUNT(*)::int AS "total" FROM "InventoryItemRelationship" r WHERE "#,
    );
    push_dependencies_where(
        &mut count_qb,
        inventory,
        range_start,
        service_keys,
        callee_keys,
    )?;
    let count_row = count_qb
        .build()
        .fetch_one(&mut **tx)
        .await
        .map_err(failed)?;
    let total_i32: i32 = count_row.try_get("total").map_err(failed)?;
    let total = usize::try_from(total_i32).unwrap_or(cap).max(cap);
    Ok((rows, total))
}

async fn read_placements(
    tx: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    range_start: DateTime<Utc>,
    service_keys: &[String],
) -> StoreResult<Vec<(String, String)>> {
    let placement_types: Vec<String> = PLACEMENT_RELATIONSHIP_TYPES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"SELECT DISTINCT r."fromEntityKey" AS "service", r."toEntityKey" AS "target" FROM "InventoryItemRelationship" r WHERE "#,
    );
    push_in_range_rel_where(&mut qb, "r", project_id, range_start);
    qb.push(r#" AND r."relationshipType" = ANY("#);
    qb.push_bind(placement_types);
    qb.push(r#"::text[]) AND r."fromEntityKey" = ANY("#);
    qb.push_bind(service_keys.to_vec());
    qb.push("::text[])");

    let rows = qb.build().fetch_all(&mut **tx).await.map_err(failed)?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get::<String, _>("service")?,
                row.try_get::<String, _>("target")?,
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(failed)
}

async fn read_runs_on_counts(
    tx: &mut Transaction<'_, Postgres>,
    inventory: &Inventory<'_>,
    range_start: DateTime<Utc>,
    winner: &WinnerScope,
    service_keys: &[String],
) -> StoreResult<Vec<Value>> {
    let placements = read_placements(tx, inventory.project, range_start, service_keys).await?;
    if placements.is_empty() {
        return Ok(Vec::new());
    }
    let target_keys: Vec<String> = placements
        .iter()
        .map(|(_, target)| target.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut qb: QueryBuilder<Postgres> =
        QueryBuilder::new(r#"SELECT i."entityKey" AS "key", i."entityType" AS "type", "#);
    push_active_sql(&mut qb, "i", range_start);
    qb.push(r#" AS "active" FROM "InventoryItem" i WHERE "#);
    push_live_item_where(&mut qb, "i", inventory)?;
    qb.push(r#" AND i."entityType" = ANY("#);
    qb.push_bind(winner.project_types.clone());
    qb.push(r#"::text[]) AND i."entityKey" = ANY("#);
    qb.push_bind(target_keys);
    qb.push("::text[])");
    push_winner_filter(&mut qb, "i", inventory, winner)?;

    let target_rows = qb.build().fetch_all(&mut **tx).await.map_err(failed)?;
    let mut target_by_key: HashMap<String, (String, bool)> = HashMap::new();
    for row in &target_rows {
        let key: String = row.try_get("key").map_err(failed)?;
        let entity_type: String = row.try_get("type").map_err(failed)?;
        let active: bool = row.try_get("active").map_err(failed)?;
        target_by_key.insert(key, (entity_type, active));
    }

    let mut counts: BTreeMap<(String, String), (usize, usize)> = BTreeMap::new();
    for (service, target_key) in placements {
        if let Some((entity_type, active)) = target_by_key.get(&target_key) {
            let entry = counts
                .entry((service, entity_type.clone()))
                .or_insert((0, 0));
            entry.1 += 1;
            if *active {
                entry.0 += 1;
            }
        }
    }

    Ok(counts
        .into_iter()
        .map(|((service, entity_type), (active, total))| {
            json!({
                "service": service,
                "type": entity_type,
                "active": active,
                "total": total,
            })
        })
        .collect())
}

fn push_infrastructure_nodes_cte(
    qb: &mut QueryBuilder<Postgres>,
    inventory: &Inventory<'_>,
    range_start: DateTime<Utc>,
    winner: &WinnerScope,
    node_types: &[String],
) -> StoreResult<()> {
    qb.push(
        r#"nodes AS MATERIALIZED (SELECT i."entityKey" AS "key", i."entityType" AS "type", i."displayName" AS "name", i."source" AS "source", i."lastSeenAt" AS "lastSeenAt", "#,
    );
    push_active_sql(qb, "i", range_start);
    qb.push(r#" AS "active" FROM "InventoryItem" i WHERE "#);
    push_live_item_where(qb, "i", inventory)?;
    qb.push(r#" AND i."entityType" = ANY("#);
    qb.push_bind(node_types.to_vec());
    qb.push("::text[])");
    push_winner_filter(qb, "i", inventory, winner)?;
    qb.push(")");
    Ok(())
}

fn push_collection_where(
    qb: &mut QueryBuilder<Postgres>,
    inventory: &Inventory<'_>,
    range_start: DateTime<Utc>,
    entity_type: &str,
    include_inactive: bool,
    name_terms: &[String],
) -> StoreResult<()> {
    push_live_item_where(qb, "i", inventory)?;
    qb.push(r#" AND i."entityType" = "#);
    qb.push_bind(entity_type.to_string());
    if !include_inactive {
        qb.push(" AND (");
        push_active_sql(qb, "i", range_start);
        qb.push(")");
    }
    push_name_terms_filter(qb, "i", name_terms);
    Ok(())
}

fn decode_pg_sections(row: Option<&PgRow>, offset: usize) -> StoreResult<(Value, bool)> {
    let Some(row) = row else {
        return Ok((empty_sections_json(), false));
    };
    let scanned_i32: i32 = row.try_get("scanned").map_err(failed)?;
    let scanned = usize::try_from(scanned_i32).unwrap_or(0);
    let sections_val: Option<Value> = row.try_get("sections").map_err(failed)?;
    let rows_val: Option<Value> = row.try_get("rows").map_err(failed)?;

    let mut totals_by_section: HashMap<&'static str, (usize, usize)> = HashMap::new();
    let mut rows_by_section: HashMap<&'static str, Vec<Value>> = HashMap::new();
    for s in TopologyConnectionSection::ALL {
        totals_by_section.insert(s.as_str(), (0, 0));
        rows_by_section.insert(s.as_str(), Vec::new());
    }

    if let Some(Value::Array(totals)) = sections_val {
        for entry in totals {
            if let Some(sec) = entry
                .get("section")
                .and_then(Value::as_str)
                .and_then(TopologyConnectionSection::parse)
            {
                let total = entry
                    .get("total")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .unwrap_or(0);
                let unknown_total = entry
                    .get("unknownTotal")
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .unwrap_or(0);
                totals_by_section.insert(sec.as_str(), (total, unknown_total));
            }
        }
    }

    if let Some(Value::Array(conn_rows)) = rows_val {
        for conn in conn_rows {
            if let Value::Object(mut obj) = conn {
                let sec = obj
                    .remove("section")
                    .and_then(|v| v.as_str().and_then(TopologyConnectionSection::parse));
                if let Some(section) = sec {
                    if let Some(bucket) = rows_by_section.get_mut(section.as_str()) {
                        bucket.push(Value::Object(obj));
                    }
                }
            }
        }
    }

    let mut sections_obj = Map::new();
    for s in TopologyConnectionSection::ALL {
        let (total, unknown_total) = totals_by_section.get(s.as_str()).copied().unwrap_or((0, 0));
        let rows = rows_by_section.remove(s.as_str()).unwrap_or_default();
        let reached = offset + rows.len();
        let next_offset = if !rows.is_empty() && reached < total {
            json!(reached)
        } else {
            Value::Null
        };
        sections_obj.insert(
            s.as_str().to_string(),
            json!({
                "total": total,
                "unknownTotal": unknown_total,
                "rows": rows,
                "nextOffset": next_offset,
            }),
        );
    }

    Ok((
        Value::Object(sections_obj),
        scanned > ENTITY_CONNECTION_SCAN_LIMIT,
    ))
}

impl PgPlatformStore {
    /// `project`'s inventory, as Topology read with this store has it.
    fn inventory(&self, project: Uuid) -> Inventory<'_> {
        Inventory {
            project,
            read: self.inventory_read(),
        }
    }

    pub(crate) async fn pg_topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(empty_service_map_response(range_start, generated_at));
        };
        let mut tx = begin_readonly_snapshot(self.pool()).await?;

        let project_types = read_project_types(&mut tx, project_uuid).await?;
        if !project_types.iter().any(|t| t == ENTITY_TYPE_SERVICE) {
            tx.commit().await.map_err(failed)?;
            return Ok(empty_service_map_response(range_start, generated_at));
        }
        let winner = read_winner_scope(&mut tx, project_uuid, project_types).await?;

        let inventory = self.inventory(project_uuid);
        let (service_rows, services_total) =
            read_service_map_entities(&mut tx, &inventory, &winner, None, MAX_SERVICE_MAP_ENTITIES)
                .await?;
        if service_rows.is_empty() {
            tx.commit().await.map_err(failed)?;
            return Ok(empty_service_map_response(range_start, generated_at));
        }

        let service_keys: Vec<String> = service_rows
            .iter()
            .map(|r| r.try_get::<String, _>("key"))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;

        let (dep_rows, deps_total) = read_dependencies_capped(
            &mut tx,
            &inventory,
            range_start,
            calls_counted_since(generated_at),
            &service_keys,
            None,
            MAX_SERVICE_MAP_DEPENDENCIES,
        )
        .await?;

        let mut dependencies = Vec::with_capacity(dep_rows.len());
        let service_key_set: HashSet<&str> = service_keys.iter().map(String::as_str).collect();
        let mut callee_key_set: BTreeSet<String> = BTreeSet::new();

        for row in &dep_rows {
            let from: String = row.try_get("from").map_err(failed)?;
            let to: String = row.try_get("to").map_err(failed)?;
            let call_count: Option<i32> = row.try_get("callCount").map_err(failed)?;
            let error_count: Option<i32> = row.try_get("errorCount").map_err(failed)?;
            let avg_duration_ms: Option<i32> = row.try_get("avgDurationMs").map_err(failed)?;
            if !service_key_set.contains(to.as_str()) {
                callee_key_set.insert(to.clone());
            }
            dependencies.push(json!({
                "from": from,
                "to": to,
                "callCount": call_count.map(i64::from),
                "errorCount": error_count.map(i64::from),
                "avgDurationMs": avg_duration_ms.map(i64::from),
            }));
        }

        let dependency_truncation = if deps_total > dependencies.len() {
            json!({ "shown": dependencies.len(), "total": deps_total })
        } else {
            Value::Null
        };

        let callee_keys: Vec<String> = callee_key_set.into_iter().collect();
        let (callee_rows, callees_total) = if callee_keys.is_empty() {
            (Vec::new(), 0)
        } else {
            let remaining = MAX_SERVICE_MAP_ENTITIES.saturating_sub(service_rows.len());
            read_service_map_entities(&mut tx, &inventory, &winner, Some(&callee_keys), remaining)
                .await?
        };

        let mut entities = Vec::with_capacity(service_rows.len() + callee_rows.len());
        for row in service_rows.iter().chain(callee_rows.iter()) {
            entities.push(service_map_entity_from_row(row).map_err(failed)?);
        }
        let entity_total = services_total + callees_total;
        let entity_truncation = if entity_total > entities.len() {
            json!({ "shown": entities.len(), "total": entity_total })
        } else {
            Value::Null
        };

        let runs_on =
            read_runs_on_counts(&mut tx, &inventory, range_start, &winner, &service_keys).await?;

        tx.commit().await.map_err(failed)?;

        Ok(json!({
            "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
            "rangeStart": iso_ms(range_start),
            "generatedAt": iso_ms(generated_at),
            "entities": entities,
            "dependencies": dependencies,
            "runsOn": runs_on,
            "entityTruncation": entity_truncation,
            "dependencyTruncation": dependency_truncation,
        }))
    }

    pub(crate) async fn pg_topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(empty_infrastructure_response(range_start, generated_at));
        };
        let mut tx = begin_readonly_snapshot(self.pool()).await?;

        let project_types = read_project_types(&mut tx, project_uuid).await?;
        let infrastructure_types: Vec<String> = project_types
            .iter()
            .filter(|t| is_topology_infrastructure_type(t))
            .cloned()
            .collect();

        let inventory = self.inventory(project_uuid);
        let InfrastructureCollections {
            collected_types,
            collections,
            total_resources: collection_total_resources,
            active_resources: collection_active_resources,
        } = read_infrastructure_collections(
            &mut tx,
            &inventory,
            range_start,
            &infrastructure_types,
        )
        .await?;

        let node_types: Vec<String> = infrastructure_types
            .into_iter()
            .filter(|t| !collected_types.contains(t))
            .collect();
        let has_services = project_types.iter().any(|t| t == ENTITY_TYPE_SERVICE);
        let winner = if !node_types.is_empty() || has_services {
            read_winner_scope(&mut tx, project_uuid, project_types).await?
        } else {
            WinnerScope {
                project_types,
                duplicate_keys: Vec::new(),
            }
        };

        let (node_rows, nodes_total, active_nodes) =
            read_infrastructure_nodes(&mut tx, &inventory, range_start, &winner, &node_types)
                .await?;
        let (node_index_by_key, nodes_json) = build_infrastructure_nodes_json(&node_rows)?;
        let truncation = if nodes_total > nodes_json.len() {
            json!({ "shown": nodes_json.len(), "total": nodes_total })
        } else {
            Value::Null
        };

        let services = if has_services {
            read_infrastructure_services(&mut tx, &inventory, &winner).await?
        } else {
            Vec::new()
        };
        let services_json: Vec<Value> = services
            .iter()
            .map(|(key, name)| json!({ "key": key, "name": name }))
            .collect();

        let (placements, infra_deps, dependency_truncation) =
            if !services.is_empty() && !nodes_json.is_empty() {
                read_infrastructure_placements_and_deps(
                    &mut tx,
                    &inventory,
                    range_start,
                    calls_counted_since(generated_at),
                    &services,
                    &node_index_by_key,
                )
                .await?
            } else {
                (Vec::new(), Vec::new(), Value::Null)
            };

        tx.commit().await.map_err(failed)?;

        Ok(json!({
            "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
            "rangeStart": iso_ms(range_start),
            "generatedAt": iso_ms(generated_at),
            "nodes": nodes_json,
            "services": services_json,
            "placements": placements,
            "dependencies": infra_deps,
            "dependencyTruncation": dependency_truncation,
            "collections": collections,
            "totals": {
                "resources": nodes_total + collection_total_resources,
                "activeResources": active_nodes + collection_active_resources,
            },
            "truncation": truncation,
        }))
    }

    pub(crate) async fn pg_topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(json!({
                "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
                "rangeStart": iso_ms(req.range_start),
                "generatedAt": iso_ms(generated_at),
                "entityType": req.entity_type,
                "total": 0,
                "items": [],
                "nextCursor": null,
            }));
        };
        let mut tx = begin_readonly_snapshot(self.pool()).await?;

        let mut count_qb: QueryBuilder<Postgres> =
            QueryBuilder::new(r#"SELECT COUNT(*)::int AS "total" FROM "InventoryItem" i WHERE "#);
        let inventory = self.inventory(project_uuid);
        push_collection_where(
            &mut count_qb,
            &inventory,
            req.range_start,
            &req.entity_type,
            req.include_inactive,
            &req.name_terms,
        )?;
        let count_row = count_qb.build().fetch_one(&mut *tx).await.map_err(failed)?;
        let total_i32: i32 = count_row.try_get("total").map_err(failed)?;
        let total = usize::try_from(total_i32).unwrap_or(0);

        let mut rows_qb: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"SELECT i."entityKey" AS "key", i."entityType" AS "type", i."displayName" AS "name", i."source" AS "source", floor(extract(epoch from i."lastSeenAt") * 1000)::bigint AS "lastSeenAt" FROM "InventoryItem" i WHERE "#,
        );
        push_collection_where(
            &mut rows_qb,
            &inventory,
            req.range_start,
            &req.entity_type,
            req.include_inactive,
            &req.name_terms,
        )?;
        if let Some(cursor) = &req.cursor {
            rows_qb.push(r#" AND (COALESCE(i."displayName", '') > "#);
            rows_qb.push_bind(cursor.name.clone());
            rows_qb.push(r#" OR (COALESCE(i."displayName", '') = "#);
            rows_qb.push_bind(cursor.name.clone());
            rows_qb.push(r#" AND i."entityKey" COLLATE "C" > "#);
            rows_qb.push_bind(cursor.key.clone());
            rows_qb.push("))");
        }
        rows_qb.push(
            r#" ORDER BY COALESCE(i."displayName", '') ASC, i."entityKey" COLLATE "C" ASC LIMIT "#,
        );
        rows_qb.push_bind(i64::try_from(req.limit + 1).unwrap_or(i64::MAX));

        let rows = rows_qb.build().fetch_all(&mut *tx).await.map_err(failed)?;
        tx.commit().await.map_err(failed)?;

        let has_more = rows.len() > req.limit;
        let slice = if has_more {
            &rows[..req.limit]
        } else {
            &rows[..]
        };
        let items: Vec<Value> = slice
            .iter()
            .map(|r| lean_entity_from_row(r).map(Value::Object))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;

        let next_cursor = if has_more {
            items.last().map(|last| {
                json!({
                    "name": last.get("name").and_then(Value::as_str).unwrap_or(""),
                    "key": last.get("key").and_then(Value::as_str).unwrap_or(""),
                })
            })
        } else {
            None
        };

        Ok(json!({
            "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
            "rangeStart": iso_ms(req.range_start),
            "generatedAt": iso_ms(generated_at),
            "entityType": req.entity_type,
            "total": total,
            "items": items,
            "nextCursor": next_cursor,
        }))
    }

    pub(crate) async fn pg_topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(json!({
                "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
                "rangeStart": iso_ms(req.range_start),
                "generatedAt": iso_ms(generated_at),
                "matches": [],
            }));
        };
        if req.types.is_empty() {
            return Ok(json!({
                "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
                "rangeStart": iso_ms(req.range_start),
                "generatedAt": iso_ms(generated_at),
                "matches": [],
            }));
        }

        let mut tx = begin_readonly_snapshot(self.pool()).await?;
        let inventory = self.inventory(project_uuid);
        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new("");
        for (idx, entry) in req.types.iter().enumerate() {
            if idx > 0 {
                qb.push(" UNION ALL ");
            }
            qb.push("(SELECT ");
            qb.push_bind(entry.entity_type.clone());
            qb.push(
                r#"::text AS "entityType", COUNT(*)::int AS "count" FROM "InventoryItem" i WHERE "#,
            );
            push_collection_where(
                &mut qb,
                &inventory,
                req.range_start,
                &entry.entity_type,
                req.include_inactive,
                &entry.name_terms,
            )?;
            qb.push(")");
        }

        let rows = qb.build().fetch_all(&mut *tx).await.map_err(failed)?;
        tx.commit().await.map_err(failed)?;

        let mut counts_by_type: HashMap<String, usize> = HashMap::new();
        for row in &rows {
            let et: String = row.try_get("entityType").map_err(failed)?;
            let count_i32: i32 = row.try_get("count").map_err(failed)?;
            counts_by_type.insert(et, usize::try_from(count_i32).unwrap_or(0));
        }

        let mut matches = Vec::new();
        for entry in &req.types {
            let count = counts_by_type.get(&entry.entity_type).copied().unwrap_or(0);
            if count > 0 {
                matches.push(json!({
                    "entityType": entry.entity_type,
                    "count": count,
                }));
            }
        }

        Ok(json!({
            "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
            "rangeStart": iso_ms(req.range_start),
            "generatedAt": iso_ms(generated_at),
            "matches": matches,
        }))
    }

    async fn pg_read_entity_and_sections(
        &self,
        project_id: &str,
        target: &TopologyEntityTarget,
        range_start: Option<DateTime<Utc>>,
        window: EntitySectionWindow,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<(Option<Value>, Value, bool)> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok((None, empty_sections_json(), false));
        };
        let all_time = range_start.is_none();
        let counted_since = range_start.map(|_| calls_counted_since(generated_at));
        let mut tx = begin_readonly_snapshot(self.pool()).await?;

        let project_types = read_project_types(&mut tx, project_uuid).await?;
        if project_types.is_empty() {
            tx.commit().await.map_err(failed)?;
            return Ok((None, empty_sections_json(), false));
        }

        let mut entity_qb: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"SELECT i."_id"::text AS "id", i."entityKey" AS "key", i."entityType" AS "type", i."displayName" AS "name", i."source" AS "source", floor(extract(epoch from i."lastSeenAt") * 1000)::bigint AS "lastSeenAt", floor(extract(epoch from i."firstSeenAt") * 1000)::bigint AS "firstSeenAt", i."resourceType" AS "resourceType", i."resourceId"::text AS "resourceId", i."identifyingAttributes" AS "identifyingAttributes", i."descriptiveAttributes" AS "descriptiveAttributes" FROM "InventoryItem" i WHERE "#,
        );
        let inventory = self.inventory(project_uuid);
        if all_time {
            push_stored_item_where(&mut entity_qb, "i", &inventory)?;
        } else {
            push_live_item_where(&mut entity_qb, "i", &inventory)?;
        }
        entity_qb.push(r#" AND i."entityType" = ANY("#);
        entity_qb.push_bind(project_types.clone());
        entity_qb.push(r#"::text[]) AND i."entityKey" = "#);
        entity_qb.push_bind(target.entity_key.clone());
        entity_qb.push(r#" ORDER BY (i."entityType" = "#);
        entity_qb.push_bind(target.entity_type.clone());
        entity_qb.push("::text) DESC NULLS LAST, ");
        if all_time {
            entity_qb.push(r#"i."isArchived" ASC, "#);
        }
        entity_qb.push(r#"i."createdAt" ASC, i."_id" DESC LIMIT 1"#);

        let Some(entity_row) = entity_qb
            .build()
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?
        else {
            tx.commit().await.map_err(failed)?;
            return Ok((None, empty_sections_json(), false));
        };

        let entity_key: String = entity_row.try_get("key").map_err(failed)?;
        let entity_type: String = entity_row.try_get("type").map_err(failed)?;
        let mut entity_obj = lean_entity_from_row(&entity_row).map_err(failed)?;
        let id_str: String = entity_row.try_get("id").map_err(failed)?;
        let first_seen_at: Option<i64> = entity_row.try_get("firstSeenAt").map_err(failed)?;
        let resource_type: Option<String> = entity_row.try_get("resourceType").map_err(failed)?;
        let resource_id: Option<String> = entity_row.try_get("resourceId").map_err(failed)?;
        let ident_attrs: Option<Value> = entity_row
            .try_get("identifyingAttributes")
            .map_err(failed)?;
        let desc_attrs: Option<Value> = entity_row
            .try_get("descriptiveAttributes")
            .map_err(failed)?;

        entity_obj.insert("id".to_string(), Value::String(id_str));
        entity_obj.insert("firstSeenAt".to_string(), json!(first_seen_at));
        entity_obj.insert(
            "resourceType".to_string(),
            resource_type.map_or(Value::Null, Value::String),
        );
        entity_obj.insert(
            "resourceId".to_string(),
            resource_id.map_or(Value::Null, Value::String),
        );
        entity_obj.insert(
            "identifyingAttributes".to_string(),
            ident_attrs.filter(Value::is_object).unwrap_or(Value::Null),
        );
        entity_obj.insert(
            "descriptiveAttributes".to_string(),
            desc_attrs.filter(Value::is_object).unwrap_or(Value::Null),
        );

        let scan_limit_i32 = i32::try_from(ENTITY_CONNECTION_SCAN_LIMIT + 1).unwrap_or(i32::MAX);
        let is_service = entity_type == ENTITY_TYPE_SERVICE;
        let placement_types: Vec<String> = PLACEMENT_RELATIONSHIP_TYPES
            .iter()
            .map(|s| (*s).to_string())
            .collect();

        let mut sec_qb: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"WITH scan_out AS MATERIALIZED (SELECT r."relationshipType" AS "relationshipType", 'out'::text AS "direction", r."toEntityKey" AS "otherKey", "#,
        );
        push_figures(&mut sec_qb, counted_since);
        sec_qb
            .push(r#", r."lastSeenAt" AS "lastSeenAt" FROM "InventoryItemRelationship" r WHERE "#);
        if let Some(start) = range_start {
            push_in_range_rel_where(&mut sec_qb, "r", project_uuid, start);
        } else {
            push_stored_row_where(&mut sec_qb, "r", project_uuid);
        }
        sec_qb.push(r#" AND r."fromEntityKey" = "#);
        sec_qb.push_bind(entity_key.clone());
        inventory.push_link_where(&mut sec_qb, "toEntityKey")?;
        sec_qb.push(r#" ORDER BY r."lastSeenAt" DESC, r."_id" ASC LIMIT "#);
        sec_qb.push_bind(scan_limit_i32);
        sec_qb.push(
            r#"::int), scan_in AS MATERIALIZED (SELECT r."relationshipType" AS "relationshipType", 'in'::text AS "direction", r."fromEntityKey" AS "otherKey", "#,
        );
        push_figures(&mut sec_qb, counted_since);
        sec_qb
            .push(r#", r."lastSeenAt" AS "lastSeenAt" FROM "InventoryItemRelationship" r WHERE "#);
        if let Some(start) = range_start {
            push_in_range_rel_where(&mut sec_qb, "r", project_uuid, start);
        } else {
            push_stored_row_where(&mut sec_qb, "r", project_uuid);
        }
        sec_qb.push(r#" AND r."toEntityKey" = "#);
        sec_qb.push_bind(entity_key.clone());
        sec_qb.push(r#" AND r."fromEntityKey" <> "#);
        sec_qb.push_bind(entity_key);
        inventory.push_link_where(&mut sec_qb, "fromEntityKey")?;
        sec_qb.push(r#" ORDER BY r."lastSeenAt" DESC, r."_id" ASC LIMIT GREATEST(0, "#);
        sec_qb.push_bind(scan_limit_i32);
        sec_qb.push(
            r#"::int - (SELECT COUNT(*)::int FROM scan_out))), scan AS (SELECT * FROM scan_out UNION ALL SELECT * FROM scan_in), others AS MATERIALIZED (SELECT DISTINCT ON (i."entityKey") i."entityKey" AS "key", "#,
        );
        if all_time {
            sec_qb.push(r#"i."_id"::text AS "id", "#);
        }
        sec_qb.push(
            r#"i."entityType" AS "type", i."displayName" AS "name" FROM "InventoryItem" i WHERE "#,
        );
        if all_time {
            push_stored_item_where(&mut sec_qb, "i", &inventory)?;
        } else {
            push_live_item_where(&mut sec_qb, "i", &inventory)?;
        }
        sec_qb.push(r#" AND i."entityType" = ANY("#);
        sec_qb.push_bind(project_types);
        sec_qb.push(r#"::text[]) AND i."entityKey" IN (SELECT s."otherKey" FROM scan s) ORDER BY i."entityKey", "#);
        if all_time {
            sec_qb.push(r#"i."isArchived" ASC, "#);
        }
        sec_qb.push(r#"i."createdAt" ASC, i."_id" DESC), classified AS MATERIALIZED (SELECT s.*, (o."key" IS NOT NULL) AS "otherKnown", "#);
        if all_time {
            sec_qb.push(r#"o."id" AS "otherId", "#);
        }
        sec_qb.push(r#"o."type" AS "otherType", o."name" AS "otherName", CASE WHEN s."relationshipType" = "#);
        sec_qb.push_bind(REL_DEPENDS_ON.to_string());
        sec_qb.push(r#" AND s."direction" = 'out' THEN 'calls' WHEN s."relationshipType" = "#);
        sec_qb.push_bind(REL_DEPENDS_ON.to_string());
        sec_qb.push(r#" THEN 'calledBy' WHEN s."direction" = 'out' AND "#);
        sec_qb.push_bind(is_service);
        sec_qb.push(r#"::boolean AND s."relationshipType" = ANY("#);
        sec_qb.push_bind(placement_types);
        sec_qb.push(format!(
            r#"::text[]) THEN 'runsOn' ELSE 'related' END AS "section", COALESCE(NULLIF(o."name", ''), CASE WHEN o."key" IS NOT NULL THEN '{UNNAMED_RESOURCE_LABEL}' ELSE '{UNDISCOVERED_RESOURCE_LABEL}' END) AS "label" FROM scan s LEFT JOIN others o ON o."key" = s."otherKey"), ranked AS (SELECT c.*, ROW_NUMBER() OVER (PARTITION BY c."section" ORDER BY CASE WHEN c."section" IN ('calls', 'calledBy') THEN c."callCount" END DESC NULLS LAST, CASE WHEN c."section" IN ('runsOn', 'related') THEN c."otherKnown" END DESC NULLS LAST, c."label" ASC, c."otherKey" COLLATE "C" ASC, c."relationshipType" COLLATE "C" ASC, c."direction" ASC) AS "rank" FROM classified c) SELECT (SELECT COUNT(*)::int FROM scan) AS "scanned", (SELECT COALESCE(json_agg(json_build_object('section', t."section", 'total', t."total", 'unknownTotal', t."unknownTotal")), '[]'::json) FROM (SELECT c."section" AS "section", COUNT(*)::int AS "total", COUNT(*) FILTER (WHERE NOT c."otherKnown")::int AS "unknownTotal" FROM classified c GROUP BY c."section") t) AS "sections", (SELECT COALESCE(json_agg(json_build_object('section', r."section", 'relationshipType', r."relationshipType", 'direction', r."direction", 'otherKey', r."otherKey", 'otherKnown', r."otherKnown", "#
        ));
        if all_time {
            sec_qb.push(r#"'otherId', r."otherId", "#);
        }
        sec_qb.push(
            r#"'otherName', r."otherName", 'otherType', r."otherType", 'callCount', r."callCount", 'errorCount', r."errorCount", 'avgDurationMs', r."avgDurationMs", 'lastSeenAt', floor(extract(epoch from r."lastSeenAt") * 1000)::bigint) ORDER BY r."section", r."rank"), '[]'::json) FROM ranked r WHERE "#,
        );

        let page_offset = match window {
            EntitySectionWindow::Top => {
                sec_qb.push(r#"r."rank" <= CASE WHEN r."section" IN ('calls', 'calledBy') THEN "#);
                sec_qb.push_bind(i32::try_from(ENTITY_DEPENDENCY_ROWS).unwrap_or(100));
                sec_qb.push("::int ELSE ");
                sec_qb.push_bind(i32::try_from(ENTITY_OTHER_ROWS).unwrap_or(25));
                sec_qb.push("::int END");
                0usize
            }
            EntitySectionWindow::Page(page) => {
                let offset_i32 = i32::try_from(page.offset).unwrap_or(0);
                let limit_i32 = i32::try_from(page.limit).unwrap_or(25);
                sec_qb.push(r#"r."section" = "#);
                sec_qb.push_bind(page.section.as_str().to_string());
                sec_qb.push(r#"::text AND r."rank" > "#);
                sec_qb.push_bind(offset_i32);
                sec_qb.push(r#"::int AND r."rank" <= "#);
                sec_qb.push_bind(offset_i32);
                sec_qb.push("::int + ");
                sec_qb.push_bind(limit_i32);
                sec_qb.push("::int");
                page.offset
            }
        };
        sec_qb.push(r#") AS "rows""#);

        let sec_row = sec_qb
            .build()
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)?;

        let (sections, is_scan_limited) = decode_pg_sections(sec_row.as_ref(), page_offset)?;
        Ok((Some(Value::Object(entity_obj)), sections, is_scan_limited))
    }

    pub(crate) async fn pg_topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let (entity, sections, is_scan_limited) = self
            .pg_read_entity_and_sections(
                project_id,
                &req.target,
                Some(req.range_start),
                EntitySectionWindow::Top,
                generated_at,
            )
            .await?;
        Ok(json!({
            "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
            "rangeStart": iso_ms(req.range_start),
            "generatedAt": iso_ms(generated_at),
            "entity": entity,
            "sections": sections,
            "isScanLimited": is_scan_limited,
        }))
    }

    pub(crate) async fn pg_topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let (_, sections, is_scan_limited) = self
            .pg_read_entity_and_sections(
                project_id,
                &req.target,
                Some(req.range_start),
                EntitySectionWindow::Page(req.page),
                generated_at,
            )
            .await?;
        let connections = sections
            .get(req.page.section.as_str())
            .cloned()
            .unwrap_or_else(
                || json!({ "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null }),
            );
        Ok(json!({
            "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
            "rangeStart": iso_ms(req.range_start),
            "generatedAt": iso_ms(generated_at),
            "section": req.page.section.as_str(),
            "connections": connections,
            "isScanLimited": is_scan_limited,
        }))
    }

    pub(crate) async fn pg_topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let (entity, sections, is_scan_limited) = self
            .pg_read_entity_and_sections(
                project_id,
                req,
                None,
                EntitySectionWindow::Top,
                generated_at,
            )
            .await?;
        Ok(json!({
            "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
            "generatedAt": iso_ms(generated_at),
            "entity": entity,
            "sections": sections,
            "isScanLimited": is_scan_limited,
        }))
    }

    pub(crate) async fn pg_topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let (_, sections, is_scan_limited) = self
            .pg_read_entity_and_sections(
                project_id,
                &req.target,
                None,
                EntitySectionWindow::Page(req.page),
                generated_at,
            )
            .await?;
        let connections = sections
            .get(req.page.section.as_str())
            .cloned()
            .unwrap_or_else(
                || json!({ "total": 0, "unknownTotal": 0, "rows": [], "nextOffset": null }),
            );
        Ok(json!({
            "formatVersion": TOPOLOGY_API_FORMAT_VERSION,
            "generatedAt": iso_ms(generated_at),
            "section": req.page.section.as_str(),
            "connections": connections,
            "isScanLimited": is_scan_limited,
        }))
    }
}

struct InfrastructureCollections {
    collected_types: HashSet<String>,
    collections: Vec<Value>,
    total_resources: usize,
    active_resources: usize,
}

async fn read_infrastructure_collections(
    tx: &mut Transaction<'_, Postgres>,
    inventory: &Inventory<'_>,
    range_start: DateTime<Utc>,
    infrastructure_types: &[String],
) -> StoreResult<InfrastructureCollections> {
    let mut collected_types: HashSet<String> = HashSet::new();
    let mut collections: Vec<Value> = Vec::new();
    let mut total_resources: usize = 0;
    let mut active_resources: usize = 0;

    if !infrastructure_types.is_empty() {
        let mut tc_qb: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"SELECT i."entityType" AS "type", COUNT(*)::int AS "total", COUNT(*) FILTER (WHERE "#,
        );
        push_active_sql(&mut tc_qb, "i", range_start);
        tc_qb.push(
            r#")::int AS "active", floor(extract(epoch from MAX(i."lastSeenAt")) * 1000)::bigint AS "lastSeenAt", floor(extract(epoch from MAX(i."lastSeenAt") FILTER (WHERE "#,
        );
        push_active_sql(&mut tc_qb, "i", range_start);
        tc_qb.push(r#")) * 1000)::bigint AS "activeLastSeenAt" FROM "InventoryItem" i WHERE "#);
        push_live_item_where(&mut tc_qb, "i", inventory)?;
        tc_qb.push(r#" AND i."entityType" = ANY("#);
        tc_qb.push_bind(infrastructure_types.to_vec());
        tc_qb.push(r#"::text[]) GROUP BY i."entityType" ORDER BY i."entityType" COLLATE "C" ASC"#);

        let tc_rows = tc_qb.build().fetch_all(&mut **tx).await.map_err(failed)?;
        for row in &tc_rows {
            let entity_type: String = row.try_get("type").map_err(failed)?;
            let total_i32: i32 = row.try_get("total").map_err(failed)?;
            let total = usize::try_from(total_i32).unwrap_or(0);
            if is_flat_infrastructure_type(&entity_type) && total > INLINE_FLAT_ITEMS_PER_TYPE {
                let active_i32: i32 = row.try_get("active").map_err(failed)?;
                let active = usize::try_from(active_i32).unwrap_or(0);
                let last_seen_at: Option<i64> = row.try_get("lastSeenAt").map_err(failed)?;
                let active_last_seen_at: Option<i64> =
                    row.try_get("activeLastSeenAt").map_err(failed)?;
                collected_types.insert(entity_type.clone());
                total_resources += total;
                active_resources += active;
                collections.push(json!({
                    "type": entity_type,
                    "total": total,
                    "active": active,
                    "lastSeenAt": last_seen_at,
                    "activeLastSeenAt": active_last_seen_at,
                }));
            }
        }
    }

    Ok(InfrastructureCollections {
        collected_types,
        collections,
        total_resources,
        active_resources,
    })
}

async fn read_infrastructure_nodes(
    tx: &mut Transaction<'_, Postgres>,
    inventory: &Inventory<'_>,
    range_start: DateTime<Utc>,
    winner: &WinnerScope,
    node_types: &[String],
) -> StoreResult<(Vec<PgRow>, usize, usize)> {
    if node_types.is_empty() {
        return Ok((Vec::new(), 0, 0));
    }
    let rel_types: Vec<String> = NESTING_RELATIONSHIP_PRIORITY_ENTRIES
        .iter()
        .map(|(k, _)| (*k).to_string())
        .collect();
    let rel_priorities: Vec<i32> = NESTING_RELATIONSHIP_PRIORITY_ENTRIES
        .iter()
        .map(|(_, r)| *r)
        .collect();
    let container_types: Vec<String> = CONTAINER_SPECIFICITY_ENTRIES
        .iter()
        .map(|(k, _)| (*k).to_string())
        .collect();
    let container_specs: Vec<i32> = CONTAINER_SPECIFICITY_ENTRIES
        .iter()
        .map(|(_, r)| *r)
        .collect();
    let nestable_types: Vec<String> = NESTABLE_CHILD_TYPES
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new("WITH ");
    push_infrastructure_nodes_cte(&mut qb, inventory, range_start, winner, node_types)?;
    qb.push(
        r#", candidates AS MATERIALIZED (SELECT r."fromEntityKey" AS "child", r."toEntityKey" AS "parent", r."relationshipType" AS "via", ("#,
    );
    qb.push_bind(rel_priorities);
    qb.push(r#"::int[])[array_position("#);
    qb.push_bind(rel_types.clone());
    qb.push(r#"::text[], r."relationshipType"::text)] AS "priority", ("#);
    qb.push_bind(container_specs);
    qb.push(r#"::int[])[array_position("#);
    qb.push_bind(container_types.clone());
    qb.push(
        r#"::text[], p."type"::text)] AS "specificity", p."active" AS "parentActive" FROM "InventoryItemRelationship" r JOIN nodes child ON child."key" = r."fromEntityKey" JOIN nodes p ON p."key" = r."toEntityKey" WHERE "#,
    );
    push_in_range_rel_where(&mut qb, "r", inventory.project, range_start);
    qb.push(r#" AND r."relationshipType" = ANY("#);
    qb.push_bind(rel_types);
    qb.push(r#"::text[]) AND r."fromEntityKey" <> r."toEntityKey" AND child."type" = ANY("#);
    qb.push_bind(nestable_types);
    qb.push(r#"::text[]) AND p."type" = ANY("#);
    qb.push_bind(container_types);
    qb.push(
        r#"::text[])), best AS (SELECT DISTINCT ON (c."child" COLLATE "C") c."child", c."parent", c."via", c."parentActive" FROM candidates c ORDER BY c."child" COLLATE "C", c."priority" DESC, c."specificity" DESC, c."parent" COLLATE "C" ASC), best_active AS (SELECT DISTINCT ON (c."child" COLLATE "C") c."child", c."parent", c."via" FROM candidates c WHERE c."parentActive" ORDER BY c."child" COLLATE "C", c."priority" DESC, c."specificity" DESC, c."parent" COLLATE "C" ASC) SELECT n."key" AS "key", n."type" AS "type", n."name" AS "name", n."source" AS "source", floor(extract(epoch from n."lastSeenAt") * 1000)::bigint AS "lastSeenAt", n."active" AS "active", b."parent" AS "parent", b."via" AS "parentVia", (b."parent" IS NOT NULL AND NOT b."parentActive") AS "parentInactive", ba."parent" AS "activeParent", ba."via" AS "activeParentVia" FROM nodes n LEFT JOIN best b ON b."child" = n."key" LEFT JOIN best_active ba ON ba."child" = n."key" ORDER BY n."type" COLLATE "C" ASC, n."key" COLLATE "C" ASC LIMIT "#,
    );
    qb.push_bind(i64::try_from(MAX_INFRASTRUCTURE_NODES + 1).unwrap_or(i64::MAX));

    let mut node_rows = qb.build().fetch_all(&mut **tx).await.map_err(failed)?;
    let (nodes_total, active_nodes) = if node_rows.len() > MAX_INFRASTRUCTURE_NODES {
        node_rows.truncate(MAX_INFRASTRUCTURE_NODES);
        let mut count_qb: QueryBuilder<Postgres> = QueryBuilder::new("WITH ");
        push_infrastructure_nodes_cte(&mut count_qb, inventory, range_start, winner, node_types)?;
        count_qb.push(
            r#" SELECT COUNT(*)::int AS "total", COUNT(*) FILTER (WHERE n."active")::int AS "active" FROM nodes n"#,
        );
        let count_row = count_qb
            .build()
            .fetch_one(&mut **tx)
            .await
            .map_err(failed)?;
        let total_i32: i32 = count_row.try_get("total").map_err(failed)?;
        let active_i32: i32 = count_row.try_get("active").map_err(failed)?;
        (
            usize::try_from(total_i32)
                .unwrap_or(MAX_INFRASTRUCTURE_NODES)
                .max(MAX_INFRASTRUCTURE_NODES),
            usize::try_from(active_i32).unwrap_or(0),
        )
    } else {
        let mut active = 0usize;
        for row in &node_rows {
            if row.try_get::<bool, _>("active").map_err(failed)? {
                active += 1;
            }
        }
        (node_rows.len(), active)
    };
    Ok((node_rows, nodes_total, active_nodes))
}

fn build_infrastructure_nodes_json(
    node_rows: &[PgRow],
) -> StoreResult<(HashMap<String, usize>, Vec<Value>)> {
    let mut node_index_by_key: HashMap<String, usize> = HashMap::with_capacity(node_rows.len());
    for (idx, row) in node_rows.iter().enumerate() {
        let key: String = row.try_get("key").map_err(failed)?;
        node_index_by_key.insert(key, idx);
    }

    let mut nodes_json = Vec::with_capacity(node_rows.len());
    for row in node_rows {
        let mut obj = lean_entity_from_row(row).map_err(failed)?;
        let parent_key: Option<String> = row.try_get("parent").map_err(failed)?;
        if let Some(parent_idx) = parent_key
            .as_deref()
            .and_then(|k| node_index_by_key.get(k).copied())
        {
            let parent_via: String = row
                .try_get::<Option<String>, _>("parentVia")
                .map_err(failed)?
                .unwrap_or_default();
            obj.insert("parent".to_string(), json!(parent_idx));
            obj.insert("parentVia".to_string(), Value::String(parent_via));
            let parent_inactive = row
                .try_get::<Option<bool>, _>("parentInactive")
                .map_err(failed)?
                .unwrap_or(false);
            if parent_inactive {
                let active_parent_key: Option<String> =
                    row.try_get("activeParent").map_err(failed)?;
                match active_parent_key
                    .as_deref()
                    .and_then(|k| node_index_by_key.get(k).copied())
                {
                    Some(active_idx) => {
                        let active_via: String = row
                            .try_get::<Option<String>, _>("activeParentVia")
                            .map_err(failed)?
                            .unwrap_or_default();
                        obj.insert("activeParent".to_string(), json!(active_idx));
                        obj.insert("activeParentVia".to_string(), Value::String(active_via));
                    }
                    None => {
                        obj.insert("activeParent".to_string(), json!(-1));
                    }
                }
            }
        }
        nodes_json.push(Value::Object(obj));
    }
    Ok((node_index_by_key, nodes_json))
}

async fn read_infrastructure_services(
    tx: &mut Transaction<'_, Postgres>,
    inventory: &Inventory<'_>,
    winner: &WinnerScope,
) -> StoreResult<Vec<(String, Option<String>)>> {
    let mut svc_qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"SELECT i."entityKey" AS "key", i."displayName" AS "name" FROM "InventoryItem" i WHERE "#,
    );
    push_live_item_where(&mut svc_qb, "i", inventory)?;
    svc_qb.push(r#" AND i."entityType" = "#);
    svc_qb.push_bind(ENTITY_TYPE_SERVICE.to_string());
    push_winner_filter(&mut svc_qb, "i", inventory, winner)?;
    svc_qb.push(r#" ORDER BY i."entityKey" COLLATE "C" ASC"#);
    let svc_rows = svc_qb.build().fetch_all(&mut **tx).await.map_err(failed)?;
    let mut services = Vec::with_capacity(svc_rows.len());
    for row in &svc_rows {
        services.push((
            row.try_get("key").map_err(failed)?,
            row.try_get("name").map_err(failed)?,
        ));
    }
    Ok(services)
}

async fn read_infrastructure_placements_and_deps(
    tx: &mut Transaction<'_, Postgres>,
    inventory: &Inventory<'_>,
    range_start: DateTime<Utc>,
    counted_since: DateTime<Utc>,
    services: &[(String, Option<String>)],
    node_index_by_key: &HashMap<String, usize>,
) -> StoreResult<(Vec<[usize; 2]>, Vec<Value>, Value)> {
    let service_index_by_key: HashMap<&str, usize> = services
        .iter()
        .enumerate()
        .map(|(idx, (k, _))| (k.as_str(), idx))
        .collect();
    let service_keys: Vec<String> = services.iter().map(|(k, _)| k.clone()).collect();
    let raw_placements = read_placements(tx, inventory.project, range_start, &service_keys).await?;

    let mut placement_set: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (svc_key, target_key) in raw_placements {
        if let (Some(&svc_idx), Some(&node_idx)) = (
            service_index_by_key.get(svc_key.as_str()),
            node_index_by_key.get(target_key.as_str()),
        ) {
            placement_set.insert((svc_idx, node_idx));
        }
    }
    let placements: Vec<[usize; 2]> = placement_set.into_iter().map(|(s, n)| [s, n]).collect();

    let placed_indexes: BTreeSet<usize> = placements.iter().map(|p| p[0]).collect();
    if placed_indexes.len() < 2 {
        return Ok((placements, Vec::new(), Value::Null));
    }

    let placed_keys: Vec<String> = placed_indexes
        .iter()
        .filter_map(|&idx| services.get(idx).map(|(k, _)| k.clone()))
        .collect();
    let (dep_rows, deps_total) = read_dependencies_capped(
        tx,
        inventory,
        range_start,
        counted_since,
        &placed_keys,
        Some(&placed_keys),
        MAX_SERVICE_MAP_DEPENDENCIES,
    )
    .await?;
    let dependency_truncation = if deps_total > dep_rows.len() {
        json!({
            "shown": dep_rows.len(),
            "total": deps_total,
        })
    } else {
        Value::Null
    };
    type InfraDepEdge = (usize, usize, Option<i64>, Option<i64>, Option<i64>);
    let mut shipped: Vec<InfraDepEdge> = Vec::new();
    for row in &dep_rows {
        let from_key: String = row.try_get("from").map_err(failed)?;
        let to_key: String = row.try_get("to").map_err(failed)?;
        if let (Some(&from), Some(&to)) = (
            service_index_by_key.get(from_key.as_str()),
            service_index_by_key.get(to_key.as_str()),
        ) {
            if from != to {
                let call_count: Option<i32> = row.try_get("callCount").map_err(failed)?;
                let error_count: Option<i32> = row.try_get("errorCount").map_err(failed)?;
                let avg_duration_ms: Option<i32> = row.try_get("avgDurationMs").map_err(failed)?;
                shipped.push((
                    from,
                    to,
                    call_count.map(i64::from),
                    error_count.map(i64::from),
                    avg_duration_ms.map(i64::from),
                ));
            }
        }
    }
    shipped.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let infra_deps = shipped
        .into_iter()
        .map(|(from, to, call_count, error_count, avg_duration_ms)| {
            json!({
                "from": from,
                "to": to,
                "callCount": call_count,
                "errorCount": error_count,
                "avgDurationMs": avg_duration_ms,
            })
        })
        .collect();
    Ok((placements, infra_deps, dependency_truncation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg_store::PgPlatformStore;
    use crate::state::{PlatformConfig, PlatformStore};
    use crate::topology::{
        TopologyCollectionCursor, TopologyCollectionRequest, TopologyCollectionSearchRequest,
        TopologyCollectionSearchType, TopologyConnectionSection, TopologyConnectionsPage,
        TopologyEntityAllTimeConnectionsRequest, TopologyEntityConnectionsRequest,
        TopologyEntityRequest, TopologyEntityTarget,
    };

    #[tokio::test]
    async fn pg_topology_service_map_infrastructure_collections_and_entity_drawers_work_live(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let now = Utc::now();
        let range_start = now - chrono::Duration::hours(24);

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Topo PG Live', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("topo-pg-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // Seed services, a database, cluster, node, pod, and > INLINE_FLAT_ITEMS_PER_TYPE flat items (s3.bucket)
        let items: Vec<(&str, &str, &str)> = vec![
            ("svc:api", "service", "api"),
            ("svc:worker", "service", "worker"),
            ("db:orders", "database", "orders-db"),
            ("k8s:cluster-1", "k8s.cluster", "prod-cluster"),
            ("k8s:node-1", "k8s.node", "node-1"),
            ("k8s:pod-1", "k8s.pod", "api-pod-1"),
        ];
        for (ek, et, name) in &items {
            sqlx::query(
                r#"INSERT INTO "InventoryItem"
                     ("_id", "version", "projectId", "entityKey", "entityType", "displayName", "source", "firstSeenAt", "lastSeenAt", "isArchived", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, 'otel', NOW() - INTERVAL '2 hours', NOW(), false, NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(ek)
            .bind(et)
            .bind(name)
            .execute(&pool)
            .await?;
        }

        // Seed 1,001 s3.bucket items (> INLINE_FLAT_ITEMS_PER_TYPE = 1000) in one SQL statement so collection path triggers!
        sqlx::query(
            r#"INSERT INTO "InventoryItem"
                 ("_id", "version", "projectId", "entityKey", "entityType", "displayName", "source", "firstSeenAt", "lastSeenAt", "isArchived", "createdAt", "updatedAt")
               SELECT gen_random_uuid(), 1, $1, 's3:bucket-' || lpad(g::text, 4, '0'), 's3.bucket', 'logs-bucket-' || lpad(g::text, 4, '0'), 'aws', NOW() - INTERVAL '2 hours', NOW(), false, NOW(), NOW()
               FROM generate_series(1, 1001) AS g"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;

        // Seed relationships: depends-on, runs-on, part-of
        let rels: Vec<(&str, &str, &str)> = vec![
            ("svc:api", "svc:worker", REL_DEPENDS_ON),
            ("svc:api", "db:orders", REL_DEPENDS_ON),
            ("svc:api", "k8s:pod-1", "runs-on"),
            ("k8s:pod-1", "k8s:node-1", "runs-on"),
            ("k8s:node-1", "k8s:cluster-1", "part-of"),
        ];
        for (from, to, rtype) in &rels {
            sqlx::query(
                r#"INSERT INTO "InventoryItemRelationship"
                     ("_id", "version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "source", "callCount", "errorCount", "avgDurationMs", "firstSeenAt", "lastSeenAt", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, 'otel', 100, 2, 15, NOW() - INTERVAL '1 hour', NOW(), NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(from)
            .bind(to)
            .bind(rtype)
            .execute(&pool)
            .await?;
        }

        let cfg = PlatformConfig::default();
        let store = PgPlatformStore::new(pool.clone(), &cfg);
        let pid = project_id.to_string();

        // 1. Service Map
        let sm = store.topology_service_map(&pid, range_start, now).await?;
        assert!(sm["entities"].as_array().is_some_and(|a| a.len() >= 2));
        assert!(sm["dependencies"].as_array().is_some_and(|a| !a.is_empty()));

        // 2. Infrastructure (includes nested cluster->node->pod AND flat s3.bucket collection!)
        let infra = store
            .topology_infrastructure(&pid, range_start, now)
            .await?;
        assert!(infra["nodes"].as_array().is_some_and(|a| !a.is_empty()));
        assert!(infra["collections"]
            .as_array()
            .is_some_and(|a| a.iter().any(|c| c["type"] == json!("s3.bucket"))));

        // 3. Collection page & collection search
        let page = store
            .topology_collection_page(
                &pid,
                &TopologyCollectionRequest {
                    range_start,
                    entity_type: "s3.bucket".into(),
                    include_inactive: true,
                    name_terms: vec!["logs-bucket".into()],
                    cursor: None,
                    limit: 10,
                },
                now,
            )
            .await?;
        assert_eq!(page["items"].as_array().map(Vec::len), Some(10));

        let search = store
            .topology_collection_search(
                &pid,
                &TopologyCollectionSearchRequest {
                    range_start,
                    include_inactive: true,
                    types: vec![TopologyCollectionSearchType {
                        entity_type: "s3.bucket".into(),
                        name_terms: vec!["bucket-0".into()],
                    }],
                },
                now,
            )
            .await?;
        assert!(search.is_object());

        // 4. Ranged entity + ranged connections + all-time entity + all-time connections
        let target = TopologyEntityTarget {
            entity_key: "svc:api".into(),
            entity_type: Some("service".into()),
        };
        let ent = store
            .topology_entity(
                &pid,
                &TopologyEntityRequest {
                    range_start,
                    target: target.clone(),
                },
                now,
            )
            .await?;
        assert!(ent.is_object());

        let conns = store
            .topology_entity_connections(
                &pid,
                &TopologyEntityConnectionsRequest {
                    range_start,
                    target: target.clone(),
                    page: TopologyConnectionsPage {
                        section: TopologyConnectionSection::Calls,
                        offset: 0,
                        limit: 10,
                    },
                },
                now,
            )
            .await?;
        assert!(conns.is_object());

        let all_time = store.topology_entity_all_time(&pid, &target, now).await?;
        assert!(all_time.is_object());

        let all_time_conns = store
            .topology_entity_all_time_connections(
                &pid,
                &TopologyEntityAllTimeConnectionsRequest {
                    target,
                    page: TopologyConnectionsPage {
                        section: TopologyConnectionSection::Calls,
                        offset: 0,
                        limit: 10,
                    },
                },
                now,
            )
            .await?;
        assert!(all_time_conns.is_object());

        // 5. Duplicate entityKey winner deduplication, cap overflow counts, cursor paging,
        //    empty/invalid project IDs, and `decode_pg_sections` coverage.
        // Insert a duplicate "svc:api" item under a different entityType (matching PG's
        // unique index on (projectId, entityType, entityKey)) + extra service "svc:billing"
        // + extra DB "db:analytics" so `read_winner_scope` finds duplicate keys and `cap = 1`
        // triggers COUNT queries.
        for (ekey, etype, name) in [
            ("svc:api", "database", "API Duplicate Key"),
            ("svc:billing", "service", "Billing Service"),
            ("db:analytics", "database", "Analytics DB"),
        ] {
            sqlx::query(
                r#"INSERT INTO "InventoryItem" (
                       "_id", "version", "projectId", "entityKey", "entityType", "displayName",
                       "source", "isArchived", "lastSeenAt", "createdAt", "updatedAt"
                   ) VALUES ($1, 1, $2, $3, $4, $5, 'otel', false, NOW(), NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(ekey)
            .bind(etype)
            .bind(name)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship" (
                   "_id", "version", "projectId", "fromEntityKey", "toEntityKey",
                   "relationshipType", "source", "callCount", "errorCount", "avgDurationMs",
                   "firstSeenAt", "lastSeenAt", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'svc:api', 'db:analytics', 'depends-on', 'otel', 20, 0, 5, NOW() - INTERVAL '1 hour', NOW(), NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;

        // Direct cap=1 transaction tests for `read_service_map_entities` & `read_dependencies_capped`
        // (both `callee_keys: None` and `Some(...)`) with active `WinnerScope` duplicate keys.
        let mut tx = begin_readonly_snapshot(&pool).await?;
        let ptypes = read_project_types(&mut tx, project_id).await?;
        let winner = read_winner_scope(&mut tx, project_id, ptypes).await?;
        assert!(winner.duplicate_keys.iter().any(|k| k == "svc:api"));

        let inventory = Inventory {
            project: project_id,
            read: None,
        };
        let (svc_capped, svc_total) =
            read_service_map_entities(&mut tx, &inventory, &winner, None, 1).await?;
        assert_eq!(svc_capped.len(), 1);
        assert!(svc_total >= 3);

        let callees = vec!["db:orders".to_string(), "db:analytics".to_string()];
        let (callee_capped, callee_total) =
            read_service_map_entities(&mut tx, &inventory, &winner, Some(&callees), 1).await?;
        assert_eq!(callee_capped.len(), 1);
        assert!(callee_total >= 2);

        let svc_keys = vec!["svc:api".to_string(), "svc:worker".to_string()];
        let (deps_capped, deps_total) =
            read_dependencies_capped(&mut tx, &inventory, range_start, now, &svc_keys, None, 1)
                .await?;
        assert_eq!(deps_capped.len(), 1);
        assert!(deps_total >= 3);

        let (deps_callee_capped, deps_callee_total) = read_dependencies_capped(
            &mut tx,
            &inventory,
            range_start,
            now,
            &svc_keys,
            Some(&callees),
            1,
        )
        .await?;
        assert_eq!(deps_callee_capped.len(), 1);
        assert!(deps_callee_total >= 2);
        tx.commit().await?;

        // Collection pagination with cursor + empty search + invalid project UUID fallbacks
        let next_cursor_obj = page["nextCursor"].as_object().cloned();
        if let Some(cur) = next_cursor_obj {
            let page2 = store
                .topology_collection_page(
                    &pid,
                    &TopologyCollectionRequest {
                        range_start,
                        entity_type: "s3.bucket".into(),
                        include_inactive: false,
                        name_terms: vec!["logs-bucket".into()],
                        cursor: Some(TopologyCollectionCursor {
                            name: cur["name"].as_str().unwrap_or("").to_string(),
                            key: cur["key"].as_str().unwrap_or("").to_string(),
                        }),
                        limit: 5,
                    },
                    now,
                )
                .await?;
            assert_eq!(page2["items"].as_array().map(Vec::len), Some(5));
        }
        let empty_search = store
            .topology_collection_search(
                &pid,
                &TopologyCollectionSearchRequest {
                    range_start,
                    include_inactive: true,
                    types: Vec::new(),
                },
                now,
            )
            .await?;
        assert_eq!(empty_search["matches"], json!([]));

        let invalid_sm = store
            .topology_service_map("not-a-uuid", range_start, now)
            .await?;
        assert_eq!(invalid_sm["entities"], json!([]));
        let invalid_infra = store
            .topology_infrastructure("not-a-uuid", range_start, now)
            .await?;
        assert_eq!(invalid_infra["nodes"], json!([]));
        let invalid_page = store
            .topology_collection_page(
                "not-a-uuid",
                &TopologyCollectionRequest {
                    range_start,
                    entity_type: "s3.bucket".into(),
                    include_inactive: true,
                    name_terms: Vec::new(),
                    cursor: None,
                    limit: 5,
                },
                now,
            )
            .await?;
        assert_eq!(invalid_page["total"], json!(0));
        let invalid_search = store
            .topology_collection_search(
                "not-a-uuid",
                &TopologyCollectionSearchRequest {
                    range_start,
                    include_inactive: true,
                    types: Vec::new(),
                },
                now,
            )
            .await?;
        assert_eq!(invalid_search["matches"], json!([]));

        // `decode_pg_sections`: None row + synthetic PG row with sections, rows, nextOffset, and scan cap
        let (empty_sec, empty_trunc) = decode_pg_sections(None, 0)?;
        assert!(!empty_trunc);
        assert_eq!(empty_sec["calls"]["total"], json!(0));

        let synth_row = sqlx::query(
            r#"SELECT $1::int AS "scanned", $2::jsonb AS "sections", $3::jsonb AS "rows""#,
        )
        .bind(i32::try_from(ENTITY_CONNECTION_SCAN_LIMIT + 5).unwrap_or(i32::MAX))
        .bind(json!([
            { "section": "calls", "total": 10, "unknownTotal": 1 },
            { "section": "calledBy", "total": 1, "unknownTotal": 0 }
        ]))
        .bind(json!([
            { "section": "calls", "key": "db:main", "type": "database" },
            { "section": "calledBy", "key": "svc:edge", "type": "service" }
        ]))
        .fetch_one(&pool)
        .await?;
        let (decoded_sec, decoded_trunc) = decode_pg_sections(Some(&synth_row), 0)?;
        assert!(decoded_trunc);
        assert_eq!(decoded_sec["calls"]["total"], json!(10));
        assert_eq!(decoded_sec["calls"]["unknownTotal"], json!(1));
        assert_eq!(decoded_sec["calls"]["nextOffset"], json!(1));
        assert_eq!(decoded_sec["calledBy"]["nextOffset"], Value::Null);

        // Cleanup
        let _ = sqlx::query(r#"DELETE FROM "InventoryItemRelationship" WHERE "projectId" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "InventoryItem" WHERE "projectId" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        Ok(())
    }
}
