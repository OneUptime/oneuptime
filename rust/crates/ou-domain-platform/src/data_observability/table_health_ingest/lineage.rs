//! Dropped-asset marking, lineage/spend persistence, database-server linking, and failure recording.

use super::*;
use crate::data_security::store_row::StoreRow;

/// The tables of `existing`, but those already dropped, that a collection neither names
/// (`seen_keys`) nor says are not watched any more (`forgotten_keys`).
pub(super) fn known_tables_not_found<'a>(
    existing: &'a [ExistingAsset],
    seen_keys: &HashSet<String>,
    forgotten_keys: &HashSet<String>,
) -> Vec<&'a ExistingAsset> {
    let is_not_found = |asset: &&ExistingAsset| {
        !asset.key.is_empty()
            && !asset.previous.is_dropped
            && !seen_keys.contains(&asset.key)
            && !forgotten_keys.contains(&asset.key)
    };
    existing.iter().filter(is_not_found).collect()
}

/// Notes that a collection which does not name every table left `not_found` out: each was last
/// collected the time before. One that is left out already is not written again.
pub(super) async fn leave_out_assets(
    pool: &PgPool,
    store: &IngestStore,
    not_found: &[&ExistingAsset],
) {
    let left_out: Vec<Uuid> = not_found
        .iter()
        .filter(|asset| asset.previous.is_judged && !asset.previous.is_left_out)
        .map(|asset| asset.previous.id)
        .collect();
    if left_out.is_empty() {
        return;
    }
    let last_collected = last_collected_of_row_sql(ASSET);
    let noted = sqlx::query(AssertSqlSafe(format!(
        r#"UPDATE "DataAsset"
           SET "lastCollectedAt" = {last_collected},
               "collectionState" = COALESCE("collectionState", '{{}}') || $2,
               "updatedAt" = NOW()
           WHERE "_id" = ANY($1)"#
    )))
    .bind(&left_out)
    .bind(json!({ LEFT_OUT: true }))
    .execute(pool)
    .await;
    if let Err(error) = noted {
        tracing::error!(
            "Data Observability: could not note that {} tables of store {} were left out: {error}",
            left_out.len(),
            store.id
        );
    }
}

pub(super) async fn mark_dropped_assets(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    not_found: &[&ExistingAsset],
    collected_at: DateTime<Utc>,
) -> usize {
    let mut dropped = 0usize;
    let last_collected = last_collected_of_row_sql(ASSET);
    for asset in not_found {
        let marked = sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "DataAsset"
               SET "isDropped" = true, "droppedAt" = $2, "lastCollectedAt" = {last_collected},
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#
        )))
        .bind(asset.previous.id)
        .bind(collected_at)
        .execute(ctx.pool)
        .await;
        if let Err(error) = marked {
            tracing::error!(
                "Data Observability: could not mark table {} of store {} dropped: {error}",
                asset.key,
                store.id
            );
            continue;
        }
        let markdown = FeedMarkdown::template(
            &["**", "** is gone from ", "."],
            &[
                MarkdownArg::Text(&asset.key),
                MarkdownArg::Text(&store.name),
            ],
        );
        write_feed_item(
            ctx.service,
            store.project_id,
            asset.previous.id,
            "AssetDropped",
            RED_500,
            markdown.as_str(),
            collected_at,
        )
        .await;
        dropped += 1;
    }
    dropped
}

pub(super) async fn record_optional_lineage_and_spend(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    snapshot: &TableHealthSnapshot,
    existing: &[ExistingAsset],
    forgotten_keys: &HashSet<String>,
    asset_id_by_key: &mut HashMap<String, Uuid>,
    collected_at: DateTime<Utc>,
) {
    // A storage path has no lineage: only a database's own catalog does.
    if let (Some(lineage), true) = (&snapshot.lineage, snapshot.engine != "storage") {
        // A cut table list leaves tables out that are still there.
        if !snapshot.is_complete {
            for asset in existing {
                if !asset.key.is_empty()
                    && !asset.previous.is_dropped
                    && !forgotten_keys.contains(&asset.key)
                {
                    asset_id_by_key
                        .entry(asset.key.clone())
                        .or_insert(asset.previous.id);
                }
            }
        }
        // Lineage is extra: one that cannot be kept never fails the collection.
        if let Err(error) = record_collected_lineage(
            ctx.pool,
            ctx.service,
            &CollectedLineageBatch {
                project_id: store.project_id,
                engine: &snapshot.engine,
                database_name: snapshot
                    .target
                    .as_ref()
                    .and_then(|t| t.database_name.as_deref()),
                lineage,
                is_view_lineage_complete: snapshot.is_view_lineage_complete,
                asset_id_by_key,
                collected_at,
            },
        )
        .await
        {
            tracing::error!(
                "Data Observability: could not record the lineage of store {}: {error}",
                store.id
            );
        }
    }

    // Spend is extra too: what cannot be kept never fails the collection.
    if let Some(spend) = &snapshot.spend {
        if let Err(error) = record_warehouse_spend(
            ctx.pool,
            ctx.service,
            store.project_id,
            store.id,
            spend,
            asset_id_by_key,
            collected_at,
        )
        .await
        {
            tracing::error!(
                "Data Observability: could not record the spend of store {}: {error}",
                store.id
            );
        }
    }
}

/// The row of a store. The server's own service tells of what a collection writes there.
fn row_of(pool: &PgPool, id: Uuid, project_id: Option<Uuid>) -> StoreRow<'_> {
    StoreRow {
        service: None,
        pool,
        id,
        project_id,
    }
}

pub(super) async fn update_store_table_health_status(
    pool: &PgPool,
    store: &IngestStore,
    snapshot: &TableHealthSnapshot,
    asset_count: usize,
    collected_at: DateTime<Utc>,
) -> Result<(), String> {
    let now = Utc::now();
    let message = (!snapshot.warnings.is_empty())
        .then(|| utf16_prefix(&snapshot.warnings.join("\n"), MAX_MESSAGE_LENGTH).to_string());
    let next_at = next_collection_time(now, TABLE_HEALTH_COLLECTION_INTERVAL_IN_MINUTES);
    let mut columns = json!({
        "tableHealthCollectedAt": collected_at,
        "tableHealthAttemptedAt": now,
        "tableHealthStatus": TABLE_HEALTH_COLLECTED,
        "tableHealthMessage": message,
        "tableHealthAssetCount": i32::try_from(asset_count).unwrap_or(i32::MAX),
        "nextTableHealthCollectionAt": next_at,
        "updatedAt": now,
    });
    if let Some(target) = &snapshot.target {
        columns["tableHealthTarget"] = target.to_json();
    }
    if let Some(skipped) = &snapshot.skipped_tables {
        columns["tableHealthSkippedTables"] =
            (skipped.as_ref()).map_or(Value::Null, |skipped| skipped.to_json());
    }
    row_of(pool, store.id, Some(store.project_id))
        .write(columns)
        .await
        .map_err(|error| error.to_string())
}

const TABLES_FORGOTTEN_PER_DELETE: usize = 100;

/// Soft-deletes previously watched tables that the engine says still exist but are no longer
/// watched (`forgetUnwatchedTables`, `#12552`).
pub(super) async fn forget_unwatched_tables(
    ctx: &IngestContext<'_>,
    store: &IngestStore,
    existing: &[ExistingAsset],
    seen_keys: &HashSet<String>,
    unwatched: Option<&[UnwatchedTable]>,
) -> (HashSet<String>, usize) {
    let mut forgotten = HashSet::new();
    let mut deleted = 0usize;
    let Some(unwatched) = unwatched else {
        return (forgotten, deleted);
    };
    if unwatched.is_empty() {
        return (forgotten, deleted);
    }
    let unwatched_keys: HashSet<String> = unwatched
        .iter()
        .map(|t| data_table_key(&t.schema, &t.name))
        .collect();
    let mut ids = Vec::new();
    for asset in existing {
        if !asset.key.is_empty()
            && unwatched_keys.contains(&asset.key)
            && !seen_keys.contains(&asset.key)
        {
            ids.push(asset.previous.id);
            forgotten.insert(asset.key.clone());
        }
    }
    for batch in ids.chunks(TABLES_FORGOTTEN_PER_DELETE) {
        let res: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
            r#"UPDATE "DataAsset"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "dataStoreId" = $2
                 AND "_id" = ANY($3) AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(store.project_id)
        .bind(store.id)
        .bind(batch)
        .fetch_all(ctx.pool)
        .await;
        match res {
            Ok(gone) => {
                deleted += batch.len();
                ctx.service
                    .announce_delete("DataAsset", &gone, store.project_id)
                    .await;
            }
            Err(error) => {
                tracing::error!(
                    "Data Observability: could not forget {} tables of store {} that are no longer watched: {error}",
                    batch.len(),
                    store.id
                );
            }
        }
    }
    (forgotten, deleted)
}

/// `TableHealthIngest.recordFailure`: the store says why, and when, and is tried again in
/// fifteen minutes. The reason is logged too; it is never a credential.
pub async fn record_failure(pool: &PgPool, store_id: Uuid, error: &str) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    let message = utf16_prefix(error, MAX_MESSAGE_LENGTH).to_string();
    tracing::warn!("Data Observability: the collection of store {store_id} failed: {message}");
    let next_at = now + Duration::minutes(FAILED_COLLECTION_RETRY_IN_MINUTES);
    row_of(pool, store_id, None)
        .write(json!({
            "tableHealthStatus": TABLE_HEALTH_FAILED,
            "tableHealthMessage": message,
            "tableHealthAttemptedAt": now,
            "nextTableHealthCollectionAt": next_at,
            "updatedAt": now,
        }))
        .await
}

/// Only when there is something to add: most collections find no new column.
pub(super) async fn write_new_personal_data_columns(
    pool: &PgPool,
    store: &IngestStore,
    found: &[NewPersonalDataColumn],
    collected_at: DateTime<Utc>,
) {
    if found.is_empty() {
        return;
    }
    let written = async {
        let previous: Option<Value> = sqlx::query_scalar(
            r#"SELECT "newPersonalDataColumns" FROM "DataStore" WHERE "_id" = $1"#,
        )
        .bind(store.id)
        .fetch_optional(pool)
        .await?
        .flatten();
        let merged = merge_new_personal_data_columns(previous.as_ref(), found, collected_at);
        let row = row_of(pool, store.id, Some(store.project_id));
        row.write(json!({ "newPersonalDataColumns": merged, "updatedAt": Utc::now() }))
            .await
    }
    .await;
    if let Err(error) = written {
        tracing::error!(
            "Data Observability: could not keep the new personal data columns of store {}: {error}",
            store.id
        );
    }
}

/// `formatDatabaseEndpoint`: `host[:port]`, the host lower case, an IPv6 one in brackets.
pub fn format_database_endpoint(host: &str, port: Option<u16>) -> String {
    let host = ou_database_agent::js::js_trim(host).to_lowercase();
    let (host, instance) = match host.split_once('\\') {
        Some((host, instance)) => (host.to_string(), instance.to_string()),
        None => (host, String::new()),
    };
    let host_part = format!(
        "{}{}",
        if host.contains(':') {
            format!("[{host}]")
        } else {
            host
        },
        if instance.is_empty() {
            String::new()
        } else {
            format!("\\{instance}")
        }
    );
    match port.filter(|p| *p >= 1) {
        Some(port) => format!("{host_part}:{port}"),
        None => host_part,
    }
}

/// `linkDatabaseServer`: the Database product's server this store's database runs on, by the
/// address the collection read - asked only until it is known; one that fails leaves the
/// collection as it was.
pub(super) async fn link_database_server(
    pool: &PgPool,
    store: &IngestStore,
    target: Option<&TableHealthTarget>,
) {
    let Some(host) = target
        .and_then(|t| t.host.as_deref())
        .filter(|h| !h.is_empty())
    else {
        return;
    };
    let endpoint = format_database_endpoint(host, target.and_then(|t| t.port));
    let linked = async {
        let current: Option<Uuid> =
            sqlx::query_scalar(r#"SELECT "databaseServerId" FROM "DataStore" WHERE "_id" = $1"#)
                .bind(store.id)
                .fetch_optional(pool)
                .await?
                .flatten();
        if current.is_some() {
            return Ok(());
        }
        let server: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "databaseServerId" FROM "DatabaseServerEndpoint"
               WHERE "projectId" = $1 AND "endpoint" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(store.project_id)
        .bind(&endpoint)
        .fetch_optional(pool)
        .await?
        .flatten();
        if let Some(server) = server {
            let row = row_of(pool, store.id, Some(store.project_id));
            row.write(json!({ "databaseServerId": server, "updatedAt": Utc::now() }))
                .await?;
        }
        Ok::<(), sqlx::Error>(())
    }
    .await;
    if let Err(error) = linked {
        tracing::debug!(
            "Data Observability: could not link store {} to its database server: {error}",
            store.id
        );
    }
}

/// `getCollectedEdgeKey`: a pipeline's edge ends in its id, so these never meet one.
pub(super) fn collected_edge_key(source: &str, upstream: Uuid, downstream: Uuid) -> String {
    format!(
        "{upstream}:{downstream}:{}",
        if source == "Query History" {
            "query"
        } else {
            "view"
        }
    )
}

pub(super) struct ResolvedEdge {
    source: String,
    upstream: Uuid,
    downstream: Uuid,
    last_seen_at: DateTime<Utc>,
    seen_by: Option<String>,
    column_mappings: Vec<ColumnMapping>,
}

pub(super) struct ProjectCatalogRow {
    store_kind: String,
    database_name: Option<String>,
    asset_id: Uuid,
    schema_name: String,
    table_name: String,
}

pub(super) fn engine_kind_for_cross_database_lineage(engine: &str) -> Option<&'static str> {
    match engine {
        "bigquery" => Some("Google BigQuery Dataset"),
        "databricks" => Some("Databricks"),
        "snowflake" => Some("Snowflake"),
        "clickhouse" => Some("ClickHouse"),
        "athena" => Some("Amazon Athena"),
        _ => None,
    }
}

pub(super) async fn load_project_catalog(
    pool: &PgPool,
    project_id: Uuid,
    store_kind: &str,
) -> Result<Vec<ProjectCatalogRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT da."_id" AS asset_id, da."schemaName", da."name",
                  ds."kind", ds."tableHealthTarget"
           FROM "DataAsset" da
           INNER JOIN "DataStore" ds ON ds."_id" = da."dataStoreId"
           WHERE da."projectId" = $1
             AND da."deletedAt" IS NULL
             AND da."isDropped" = false
             AND ds."deletedAt" IS NULL
             AND ds."isArchived" = false
             AND ds."kind" = $2"#,
    )
    .bind(project_id)
    .bind(store_kind)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let target: Option<Value> = row.try_get("tableHealthTarget")?;
        let database_name = target
            .as_ref()
            .and_then(|t| t.get("databaseName"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        out.push(ProjectCatalogRow {
            store_kind: row.try_get("kind")?,
            database_name,
            asset_id: row.try_get("asset_id")?,
            schema_name: row
                .try_get::<Option<String>, _>("schemaName")?
                .unwrap_or_default()
                .to_lowercase(),
            table_name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default()
                .to_lowercase(),
        });
    }
    Ok(out)
}

pub(super) fn match_cross_database_upstream(
    catalog: &[ProjectCatalogRow],
    engine: &str,
    edge: &CollectedLineageEdge,
) -> Option<Uuid> {
    let target_kind = engine_kind_for_cross_database_lineage(engine)?;
    let want_schema = edge.upstream_schema.trim().to_lowercase();
    let want_table = edge.upstream_table.trim().to_lowercase();
    if want_schema.is_empty() || want_table.is_empty() {
        return None;
    }

    // Mirrors `CollectedLineage.getUpstreamDataset` + `DatasetMatching.matchDataset`:
    // - BigQuery / Databricks / Snowflake match against `upstream_database` (must equal the
    //   candidate store's `databaseName`; multiple stores sharing the same database/project name
    //   disambiguate by `(schema, table)`).
    // - Athena matches `upstream_schema` as both `databaseName` and `schema`.
    // - ClickHouse matches `upstream_schema` as `databaseName` (or a server-wide store with
    //   `databaseName = None`) and `schema`.
    let (want_db, allow_server_wide) = match engine {
        "bigquery" | "databricks" | "snowflake" => {
            let db = edge
                .upstream_database
                .as_deref()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())?;
            (db, false)
        }
        "athena" => (want_schema.clone(), false),
        "clickhouse" => (want_schema.clone(), true),
        _ => return None,
    };

    let mut matches = catalog.iter().filter(|row| {
        if row.store_kind != target_kind {
            return false;
        }
        if row.schema_name != want_schema || row.table_name != want_table {
            return false;
        }
        match row.database_name.as_deref() {
            Some(store_db) => store_db == want_db,
            None => allow_server_wide,
        }
    });
    let first = matches.next()?;
    // Ambiguous match across two stores: refuse to guess.
    matches.next().is_none().then_some(first.asset_id)
}

struct CollectedLineageBatch<'a> {
    project_id: Uuid,
    engine: &'a str,
    database_name: Option<&'a str>,
    lineage: &'a [CollectedLineageEdge],
    is_view_lineage_complete: bool,
    asset_id_by_key: &'a HashMap<String, Uuid>,
    collected_at: DateTime<Utc>,
}

/// `CollectedLineage.record`: the lineage a database says, kept as edges - once per pair and
/// source, written only when it changes; when every view was read, a view edge no longer
/// reported is deleted.
async fn record_collected_lineage(
    pool: &PgPool,
    service: &PgService,
    batch: &CollectedLineageBatch<'_>,
) -> Result<(), String> {
    let &CollectedLineageBatch {
        project_id,
        engine,
        database_name,
        lineage,
        is_view_lineage_complete,
        asset_id_by_key,
        collected_at,
    } = batch;
    let own_database = database_name.unwrap_or_default().to_lowercase();
    let mut catalog: Option<Vec<ProjectCatalogRow>> = None;
    let mut edges: Vec<ResolvedEdge> = Vec::new();

    for edge in lineage {
        let Some(downstream) = asset_id_by_key
            .get(&data_table_key(
                &edge.downstream_schema,
                &edge.downstream_table,
            ))
            .copied()
        else {
            continue;
        };
        let is_own = edge
            .upstream_database
            .as_deref()
            .is_none_or(|db| db.is_empty() || db.to_lowercase() == own_database);
        let mut upstream = is_own
            .then(|| {
                asset_id_by_key
                    .get(&data_table_key(&edge.upstream_schema, &edge.upstream_table))
                    .copied()
            })
            .flatten();

        if upstream.is_none() {
            if let Some(kind) = engine_kind_for_cross_database_lineage(engine) {
                if catalog.is_none() {
                    catalog = Some(
                        load_project_catalog(pool, project_id, kind)
                            .await
                            .map_err(|e| e.to_string())?,
                    );
                }
                if let Some(rows) = &catalog {
                    upstream = match_cross_database_upstream(rows, engine, edge);
                }
            }
        }

        let Some(upstream) = upstream.filter(|id| *id != downstream) else {
            continue;
        };
        edges.push(ResolvedEdge {
            source: edge.source.clone(),
            upstream,
            downstream,
            last_seen_at: match edge.seconds_since_seen {
                Some(since) => collected_at - seconds(since),
                None => collected_at,
            },
            seen_by: edge.seen_by.clone(),
            column_mappings: edge.column_mappings.clone(),
        });
    }
    let downstream_ids: Vec<Uuid> = if is_view_lineage_complete {
        asset_id_by_key.values().copied().collect()
    } else {
        edges.iter().map(|edge| edge.downstream).collect()
    };
    if downstream_ids.is_empty() {
        return Ok(());
    }
    // Two rows of one pair keep the later sighting and merged column mappings.
    let mut by_key: BTreeMap<String, ResolvedEdge> = BTreeMap::new();
    for edge in edges {
        let key = collected_edge_key(&edge.source, edge.upstream, edge.downstream);
        match by_key.get_mut(&key) {
            Some(known) => {
                let merged = if edge.column_mappings.is_empty() {
                    known.column_mappings.clone()
                } else {
                    let edge_json = mappings_json(&edge.column_mappings);
                    merge_column_mappings(&known.column_mappings, Some(&edge_json))
                };
                if edge.last_seen_at > known.last_seen_at {
                    known.last_seen_at = edge.last_seen_at;
                    known.seen_by = edge.seen_by.or_else(|| known.seen_by.take());
                }
                known.column_mappings = merged;
            }
            None => {
                by_key.insert(key, edge);
            }
        }
    }
    let kept_rows = sqlx::query(
        r#"SELECT "_id", "edgeKey", "source", "lastSeenAt", "seenBy", "columnMappings"
           FROM "DataAssetLineage"
           WHERE "projectId" = $1 AND "downstreamDataAssetId" = ANY($2)
             AND "source" = ANY($3) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&downstream_ids)
    .bind(vec![
        "Query History".to_string(),
        "View Definition".to_string(),
    ])
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    struct KeptEdge {
        id: Uuid,
        source: String,
        last_seen_at: DateTime<Utc>,
        seen_by: Option<String>,
        column_mappings: Vec<ColumnMapping>,
    }
    let mut kept: HashMap<String, KeptEdge> = HashMap::new();
    for row in &kept_rows {
        let key: Option<String> = row.try_get("edgeKey").map_err(|e| e.to_string())?;
        let seen: Option<DateTime<Utc>> = row.try_get("lastSeenAt").map_err(|e| e.to_string())?;
        let (Some(key), Some(seen)) = (key, seen) else {
            continue;
        };
        let raw_mappings: Option<Value> =
            row.try_get("columnMappings").map_err(|e| e.to_string())?;
        let mappings = raw_mappings
            .as_ref()
            .map(read_column_mappings)
            .unwrap_or_default();
        kept.insert(
            key,
            KeptEdge {
                id: row.try_get("_id").map_err(|e| e.to_string())?,
                source: row
                    .try_get::<Option<String>, _>("source")
                    .map_err(|e| e.to_string())?
                    .unwrap_or_else(|| "Pipeline".to_string()),
                last_seen_at: seen,
                seen_by: row.try_get("seenBy").map_err(|e| e.to_string())?,
                column_mappings: mappings,
            },
        );
    }
    let table = find_table("DataAssetLineage").ok_or("The DataAssetLineage table is unknown.")?;
    for (key, edge) in &by_key {
        match kept.get(key) {
            None => {
                let mut data = Map::new();
                data.insert("projectId".to_string(), json!(project_id.to_string()));
                data.insert(
                    "upstreamDataAssetId".to_string(),
                    json!(edge.upstream.to_string()),
                );
                data.insert(
                    "downstreamDataAssetId".to_string(),
                    json!(edge.downstream.to_string()),
                );
                data.insert("edgeKey".to_string(), json!(key));
                data.insert("source".to_string(), json!(edge.source));
                data.insert("firstSeenAt".to_string(), json!(iso(edge.last_seen_at)));
                data.insert("lastSeenAt".to_string(), json!(iso(edge.last_seen_at)));
                if !edge.column_mappings.is_empty() {
                    data.insert(
                        "columnMappings".to_string(),
                        mappings_json(&edge.column_mappings),
                    );
                }
                if let Some(seen_by) = &edge.seen_by {
                    data.insert("seenBy".to_string(), json!(seen_by));
                }
                // Another collection of the project kept it first (the key is unique).
                if let Err(error) = service
                    .create(table, data, &InteractionProps::root(), Vec::new())
                    .await
                {
                    tracing::debug!(
                        "Data Observability: lineage edge {key} was not created: {error}"
                    );
                }
            }
            Some(existing) => {
                let precision = if edge.source == "Query History" {
                    QUERY_EDGE_SEEN_PRECISION_IN_SECONDS
                } else {
                    VIEW_EDGE_SEEN_PRECISION_IN_SECONDS
                };
                let edge_json = mappings_json(&edge.column_mappings);
                let merged_mappings =
                    merge_column_mappings(&existing.column_mappings, Some(&edge_json));
                let has_new_columns = merged_mappings != existing.column_mappings;
                if has_new_columns
                    || (edge.last_seen_at - existing.last_seen_at).num_milliseconds()
                        >= precision * 1000
                {
                    let updated_mappings = has_new_columns.then(|| mappings_json(&merged_mappings));
                    sqlx::query(
                        r#"UPDATE "DataAssetLineage"
                           SET "lastSeenAt" = $2,
                               "seenBy" = $3,
                               "columnMappings" = COALESCE($4, "columnMappings"),
                               "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(existing.id)
                    .bind(edge.last_seen_at.max(existing.last_seen_at))
                    .bind(edge.seen_by.clone().or_else(|| existing.seen_by.clone()))
                    .bind(updated_mappings)
                    .execute(pool)
                    .await
                    .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    if is_view_lineage_complete {
        let gone: Vec<Uuid> = kept
            .iter()
            .filter(|(key, existing)| {
                existing.source == "View Definition" && !by_key.contains_key(*key)
            })
            .map(|(_, existing)| existing.id)
            .collect();
        if !gone.is_empty() {
            sqlx::query(
                r#"UPDATE "DataAssetLineage" SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&gone)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn record_collected_lineage_merges_duplicate_sightings_and_soft_deletes_stale_view_edges(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let store_id = Uuid::new_v4();
        let upstream_id = Uuid::new_v4();
        let downstream_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'LineageTest', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("lin-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider")
               VALUES ($1, 1, $2, 'warehouse', 'wh-1', 'PostgreSQL', 'postgresql')"#,
        )
        .bind(store_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        for (aid, key, name) in [
            (upstream_id, "public.raw_orders", "raw_orders"),
            (downstream_id, "public.orders_view", "orders_view"),
        ] {
            sqlx::query(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName", "name")
                   VALUES ($1, 1, $2, $3, $4, 'public', $5)"#,
            )
            .bind(aid)
            .bind(project_id)
            .bind(store_id)
            .bind(key)
            .bind(name)
            .execute(&pool)
            .await?;
        }
        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let asset_id_by_key = HashMap::from([
            (data_table_key("public", "raw_orders"), upstream_id),
            (data_table_key("public", "orders_view"), downstream_id),
        ]);
        let collected_at = Utc::now();

        // Duplicate Query History sightings for the same pair merge column mappings and keep later sighting,
        // alongside one View Definition edge.
        let edges = vec![
            CollectedLineageEdge {
                source: "Query History".to_string(),
                upstream_database: None,
                upstream_schema: "public".to_string(),
                upstream_table: "raw_orders".to_string(),
                downstream_schema: "public".to_string(),
                downstream_table: "orders_view".to_string(),
                seconds_since_seen: Some(120),
                seen_by: Some("old-runner".to_string()),
                column_mappings: vec![ColumnMapping {
                    upstream_column: "id".to_string(),
                    downstream_column: "order_id".to_string(),
                }],
            },
            CollectedLineageEdge {
                source: "Query History".to_string(),
                upstream_database: None,
                upstream_schema: "public".to_string(),
                upstream_table: "raw_orders".to_string(),
                downstream_schema: "public".to_string(),
                downstream_table: "orders_view".to_string(),
                seconds_since_seen: Some(10),
                seen_by: Some("new-runner".to_string()),
                column_mappings: vec![ColumnMapping {
                    upstream_column: "total".to_string(),
                    downstream_column: "amount".to_string(),
                }],
            },
            CollectedLineageEdge {
                source: "View Definition".to_string(),
                upstream_database: None,
                upstream_schema: "public".to_string(),
                upstream_table: "raw_orders".to_string(),
                downstream_schema: "public".to_string(),
                downstream_table: "orders_view".to_string(),
                seconds_since_seen: None,
                seen_by: None,
                column_mappings: Vec::new(),
            },
        ];
        record_collected_lineage(
            &pool,
            &service,
            &CollectedLineageBatch {
                project_id,
                engine: "postgresql",
                database_name: Some("analytics"),
                lineage: &edges,
                is_view_lineage_complete: true,
                asset_id_by_key: &asset_id_by_key,
                collected_at,
            },
        )
        .await?;

        let rows: Vec<(String, Option<String>, Option<Value>)> = sqlx::query_as(
            r#"SELECT "source", "seenBy", "columnMappings"
               FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "source" ASC"#,
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].0, "Query History");
        assert_eq!(rows[0].1.as_deref(), Some("new-runner"));
        assert_eq!(
            rows[0].2.as_ref().and_then(Value::as_array).map(Vec::len),
            Some(2),
            "{:?}",
            rows[0].2
        );
        assert_eq!(rows[1].0, "View Definition");

        // Second pass with `is_view_lineage_complete = true` and no View Definition edges
        // soft-deletes the stale View Definition edge while preserving Query History.
        record_collected_lineage(
            &pool,
            &service,
            &CollectedLineageBatch {
                project_id,
                engine: "postgresql",
                database_name: Some("analytics"),
                lineage: &[],
                is_view_lineage_complete: true,
                asset_id_by_key: &asset_id_by_key,
                collected_at: collected_at + chrono::Duration::minutes(5),
            },
        )
        .await?;
        let active_sources: Vec<String> = sqlx::query_scalar(
            r#"SELECT "source" FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(active_sources, vec!["Query History".to_string()]);
        Ok(())
    }
}
