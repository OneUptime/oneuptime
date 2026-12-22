//! What the reader of a lineage drawing may read (Node's `DataLineageReadable`,
//! `withNamedReadable`, `DataLineageReadableCache` and `scopeDataLineageReader`, at
//! `9d77202ce4e`).
//!
//! A role limited to what its members own, or to some labels, never learns the name of a table or
//! pipeline it may not read, nor that one is there: such a table is never read, so it is not
//! drawn, not counted, and the walk stops there; a row naming it at either end is not kept; and a
//! pipeline it may not read is never named - a row between two tables it may read is kept without
//! the pipeline, as a row whose pipeline is gone is.

use crate::data_observability::lineage::columns::ColumnMapping;
use crate::data_observability::lineage::reader::{
    DashboardRow, Direction, EdgeRow, LineageReader, PipelineRow, TablePair, TableRow, READ_CHUNK,
};
use crate::data_observability::read_scope::ReadScope;
use async_trait::async_trait;
use ou_db_pg::{DbError, PgService};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Which of the tables and pipelines a read names its reader may read.
#[async_trait]
pub trait Readable: Send + Sync {
    /// Of these tables, the ones the reader may read.
    async fn readable_table_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError>;
    /// Of these pipelines, the ones the reader may read.
    async fn readable_pipeline_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError>;
}

fn unique(ids: &[Uuid]) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    ids.iter().copied().filter(|id| seen.insert(*id)).collect()
}

/// What a caller's scope reads (`getReadable`): asked of the database a few hundred ids at a
/// time, as their grants narrow the reads of each.
#[derive(Debug)]
pub struct ScopeReadable<'a> {
    /// Reads the records.
    pub service: &'a PgService,
    /// The caller's scope.
    pub scope: &'a ReadScope<'a>,
}

#[async_trait]
impl Readable for ScopeReadable<'_> {
    async fn readable_table_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
        if self.scope.is_whole_project() {
            return Ok(ids.iter().copied().collect());
        }
        let mut found = HashSet::new();
        for chunk in unique(ids).chunks(READ_CHUNK) {
            found.extend(self.scope.readable_tables(self.service, chunk).await?);
        }
        Ok(found)
    }

    async fn readable_pipeline_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
        if self.scope.is_whole_project() {
            return Ok(ids.iter().copied().collect());
        }
        let mut found = HashSet::new();
        for chunk in unique(ids).chunks(READ_CHUNK) {
            found.extend(self.scope.readable_pipelines(self.service, chunk).await?);
        }
        Ok(found)
    }
}

/// The tables and pipelines a record names itself (`DataLineageNamed`): a data alert's own table,
/// or its pipeline. Everyone who may see the alert reads their names on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Named {
    /// Tables.
    pub data_asset_ids: Vec<Uuid>,
    /// Pipelines.
    pub data_pipeline_ids: Vec<Uuid>,
}

/// A scope, with what the record it reads for names itself besides (`withNamedReadable`).
pub struct NamedReadable<R> {
    readable: R,
    tables: HashSet<Uuid>,
    pipelines: HashSet<Uuid>,
}

impl<R> std::fmt::Debug for NamedReadable<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NamedReadable")
            .field("tables", &self.tables)
            .field("pipelines", &self.pipelines)
            .finish_non_exhaustive()
    }
}

impl<R: Readable> NamedReadable<R> {
    /// `readable`, reading `named` whatever it says of them.
    pub fn new(readable: R, named: &Named) -> Self {
        Self {
            readable,
            tables: named.data_asset_ids.iter().copied().collect(),
            pipelines: named.data_pipeline_ids.iter().copied().collect(),
        }
    }
}

async fn readable_of<'a, F>(
    ids: &[Uuid],
    named: &HashSet<Uuid>,
    read: F,
) -> Result<HashSet<Uuid>, DbError>
where
    F: FnOnce(Vec<Uuid>) -> futures::future::BoxFuture<'a, Result<HashSet<Uuid>, DbError>>,
{
    let others: Vec<Uuid> = ids
        .iter()
        .copied()
        .filter(|id| !named.contains(id))
        .collect();
    let mut found = if others.is_empty() {
        HashSet::new()
    } else {
        read(others).await?
    };
    found.extend(ids.iter().copied().filter(|id| named.contains(id)));
    Ok(found)
}

#[async_trait]
impl<R: Readable> Readable for NamedReadable<R> {
    async fn readable_table_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
        readable_of(ids, &self.tables, |others| {
            Box::pin(async move { self.readable.readable_table_ids(&others).await })
        })
        .await
    }

    async fn readable_pipeline_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
        readable_of(ids, &self.pipelines, |others| {
            Box::pin(async move { self.readable.readable_pipeline_ids(&others).await })
        })
        .await
    }
}

/// What a reader may read of the tables and pipelines its reads name, asked once each and
/// remembered for the reader's life - one request (`DataLineageReadableCache`).
pub struct ReadableCache<'a> {
    readable: &'a dyn Readable,
    tables: Mutex<HashMap<Uuid, bool>>,
    pipelines: Mutex<HashMap<Uuid, bool>>,
}

impl std::fmt::Debug for ReadableCache<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadableCache")
            .field("tables", &*self.tables.lock())
            .field("pipelines", &*self.pipelines.lock())
            .finish_non_exhaustive()
    }
}

impl<'a> ReadableCache<'a> {
    /// What `readable` says, remembered.
    pub fn new(readable: &'a dyn Readable) -> Self {
        Self {
            readable,
            tables: Mutex::new(HashMap::new()),
            pipelines: Mutex::new(HashMap::new()),
        }
    }

    /// Learns which of these tables it may read.
    pub async fn know_tables(&self, ids: &[Uuid]) -> Result<(), DbError> {
        let unknown: Vec<Uuid> = {
            let known = self.tables.lock();
            unique(ids)
                .into_iter()
                .filter(|id| !known.contains_key(id))
                .collect()
        };
        if unknown.is_empty() {
            return Ok(());
        }
        let found = self.readable.readable_table_ids(&unknown).await?;
        let mut known = self.tables.lock();
        for id in unknown {
            known.insert(id, found.contains(&id));
        }
        Ok(())
    }

    /// Learns which of these pipelines it may read.
    pub async fn know_pipelines(&self, ids: &[Uuid]) -> Result<(), DbError> {
        let unknown: Vec<Uuid> = {
            let known = self.pipelines.lock();
            unique(ids)
                .into_iter()
                .filter(|id| !known.contains_key(id))
                .collect()
        };
        if unknown.is_empty() {
            return Ok(());
        }
        let found = self.readable.readable_pipeline_ids(&unknown).await?;
        let mut known = self.pipelines.lock();
        for id in unknown {
            known.insert(id, found.contains(&id));
        }
        Ok(())
    }

    /// Asked once known: whether it may read this table.
    pub fn is_table(&self, id: Option<Uuid>) -> bool {
        id.is_some_and(|id| self.tables.lock().get(&id).copied().unwrap_or(false))
    }

    /// Asked once known: whether it may read this pipeline.
    pub fn is_pipeline(&self, id: Option<Uuid>) -> bool {
        id.is_some_and(|id| self.pipelines.lock().get(&id).copied().unwrap_or(false))
    }

    /// Of these tables, the ones it may read, in their order.
    pub async fn tables_of(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, DbError> {
        self.know_tables(ids).await?;
        Ok(ids
            .iter()
            .copied()
            .filter(|id| self.is_table(Some(*id)))
            .collect())
    }

    /// Of these pipelines, the ones it may read, in their order.
    pub async fn pipelines_of(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, DbError> {
        self.know_pipelines(ids).await?;
        Ok(ids
            .iter()
            .copied()
            .filter(|id| self.is_pipeline(Some(*id)))
            .collect())
    }

    /// The rows it may read: one naming a table it may not read, at either end, is not kept; a
    /// pipeline it may not read is taken off a row between two of its tables, and a row that
    /// says only that the pipeline writes a table is not kept.
    pub async fn keep_rows(&self, rows: Vec<EdgeRow>) -> Result<Vec<EdgeRow>, DbError> {
        let tables: Vec<Uuid> = rows
            .iter()
            .flat_map(|row| {
                std::iter::once(row.downstream_data_asset_id).chain(row.upstream_data_asset_id)
            })
            .collect();
        self.know_tables(&tables).await?;
        let pipelines: Vec<Uuid> = rows.iter().filter_map(|row| row.data_pipeline_id).collect();
        self.know_pipelines(&pipelines).await?;
        let mut kept = Vec::new();
        for mut row in rows {
            let ends_readable = self.is_table(Some(row.downstream_data_asset_id))
                && row
                    .upstream_data_asset_id
                    .is_none_or(|upstream| self.is_table(Some(upstream)));
            if !ends_readable {
                continue;
            }
            if row.data_pipeline_id.is_some() && !self.is_pipeline(row.data_pipeline_id) {
                // Only that the pipeline writes the table: nothing of it may be said.
                if row.upstream_data_asset_id.is_none() {
                    continue;
                }
                row.data_pipeline_id = None;
            }
            kept.push(row);
        }
        Ok(kept)
    }
}

/// A reader that reads only what its reader may read (`scopeDataLineageReader`).
pub struct ScopedReader<'a> {
    base: &'a dyn LineageReader,
    cache: ReadableCache<'a>,
}

impl std::fmt::Debug for ScopedReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopedReader")
            .field("cache", &self.cache)
            .finish_non_exhaustive()
    }
}

impl<'a> ScopedReader<'a> {
    /// `base`, read as `readable` allows.
    pub fn new(base: &'a dyn LineageReader, readable: &'a dyn Readable) -> Self {
        Self {
            base,
            cache: ReadableCache::new(readable),
        }
    }
}

#[async_trait]
impl LineageReader for ScopedReader<'_> {
    async fn read_edges(
        &self,
        direction: Direction,
        data_asset_ids: &[Uuid],
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError> {
        let from = self.cache.tables_of(data_asset_ids).await?;
        if from.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.base.read_edges(direction, &from, limit).await?;
        self.cache.keep_rows(rows).await
    }

    async fn read_pipeline_edges(
        &self,
        data_pipeline_id: Uuid,
        limit: usize,
    ) -> Result<Vec<EdgeRow>, DbError> {
        self.cache.know_pipelines(&[data_pipeline_id]).await?;
        if !self.cache.is_pipeline(Some(data_pipeline_id)) {
            return Ok(Vec::new());
        }
        let rows = self
            .base
            .read_pipeline_edges(data_pipeline_id, limit)
            .await?;
        self.cache.keep_rows(rows).await
    }

    async fn read_tables(&self, data_asset_ids: &[Uuid]) -> Result<Vec<TableRow>, DbError> {
        let ids = self.cache.tables_of(data_asset_ids).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.base.read_tables(&ids).await
    }

    async fn read_pipelines(
        &self,
        data_pipeline_ids: &[Uuid],
    ) -> Result<Vec<PipelineRow>, DbError> {
        let ids = self.cache.pipelines_of(data_pipeline_ids).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.base.read_pipelines(&ids).await
    }

    async fn read_open_alert_counts(
        &self,
        data_asset_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, i64>, DbError> {
        let ids = self.cache.tables_of(data_asset_ids).await?;
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        self.base.read_open_alert_counts(&ids).await
    }

    async fn read_dashboards(
        &self,
        data_asset_ids: &[Uuid],
        limit: usize,
        drawn: Option<&[Uuid]>,
    ) -> Result<(Vec<DashboardRow>, i64), DbError> {
        let ids = self.cache.tables_of(data_asset_ids).await?;
        if ids.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let drawn = match drawn {
            Some(drawn) => Some(self.cache.tables_of(drawn).await?),
            None => None,
        };
        self.base
            .read_dashboards(&ids, limit, drawn.as_deref())
            .await
    }

    async fn read_column_mappings(
        &self,
        pairs: &[TablePair],
        data_pipeline_id: Option<Uuid>,
    ) -> Result<HashMap<TablePair, Vec<ColumnMapping>>, DbError> {
        let tables: Vec<Uuid> = pairs
            .iter()
            .flat_map(|pair| [pair.upstream, pair.downstream])
            .collect();
        self.cache.know_tables(&tables).await?;
        if let Some(pipeline) = data_pipeline_id {
            self.cache.know_pipelines(&[pipeline]).await?;
            if !self.cache.is_pipeline(Some(pipeline)) {
                return Ok(HashMap::new());
            }
        }
        let kept: Vec<TablePair> = pairs
            .iter()
            .copied()
            .filter(|pair| {
                self.cache.is_table(Some(pair.upstream))
                    && self.cache.is_table(Some(pair.downstream))
            })
            .collect();
        if kept.is_empty() {
            return Ok(HashMap::new());
        }
        self.base
            .read_column_mappings(&kept, data_pipeline_id)
            .await
    }

    fn reads_column_order(&self) -> bool {
        self.base.reads_column_order()
    }

    async fn read_column_order(&self, data_asset_id: Uuid) -> Result<Vec<String>, DbError> {
        self.cache.know_tables(&[data_asset_id]).await?;
        if self.cache.is_table(Some(data_asset_id)) {
            self.base.read_column_order(data_asset_id).await
        } else {
            Ok(Vec::new())
        }
    }
}

/// Of the rows that say a pipeline writes a table, read on their own rather than by a walk, the
/// ones its reader may be told of (`keepReadableWrites`): a pipeline it may not read is never
/// named, nor one whose only rows into the table come from a table it may not read. Every row for
/// a reader whose scope narrows nothing (none).
pub async fn keep_readable_writes(
    rows: Vec<EdgeRow>,
    readable: Option<&dyn Readable>,
) -> Result<Vec<EdgeRow>, DbError> {
    let Some(readable) = readable else {
        return Ok(rows);
    };
    if rows.is_empty() {
        return Ok(rows);
    }
    let writes: Vec<EdgeRow> = rows
        .into_iter()
        .filter(|row| row.data_pipeline_id.is_some())
        .collect();
    let kept = ReadableCache::new(readable).keep_rows(writes).await?;
    // A row kept without its pipeline names no writer.
    Ok(kept
        .into_iter()
        .filter(|row| row.data_pipeline_id.is_some())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::lineage::memory::{ColumnRow, MemoryGraph};
    use serde_json::json;

    struct StaticReadable {
        tables: HashSet<Uuid>,
        pipelines: HashSet<Uuid>,
    }

    #[async_trait]
    impl Readable for StaticReadable {
        async fn readable_table_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
            Ok(ids
                .iter()
                .copied()
                .filter(|id| self.tables.contains(id))
                .collect())
        }

        async fn readable_pipeline_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
            Ok(ids
                .iter()
                .copied()
                .filter(|id| self.pipelines.contains(id))
                .collect())
        }
    }

    #[tokio::test]
    async fn named_readable_cache_and_scoped_reader_filter_tables_pipelines_and_columns(
    ) -> Result<(), DbError> {
        let allowed_t = Uuid::new_v4();
        let named_t = Uuid::new_v4();
        let secret_t = Uuid::new_v4();
        let allowed_p = Uuid::new_v4();
        let named_p = Uuid::new_v4();
        let secret_p = Uuid::new_v4();

        let base_readable = StaticReadable {
            tables: HashSet::from([allowed_t]),
            pipelines: HashSet::from([allowed_p]),
        };
        let named = NamedReadable::new(
            base_readable,
            &Named {
                data_asset_ids: vec![named_t],
                data_pipeline_ids: vec![named_p],
            },
        );
        assert!(format!("{named:?}").contains("NamedReadable"));

        // Named ids bypass underlying readable lookup when they are the only ones asked.
        assert_eq!(
            named.readable_table_ids(&[named_t]).await?,
            HashSet::from([named_t])
        );
        assert_eq!(
            named
                .readable_table_ids(&[allowed_t, named_t, secret_t])
                .await?,
            HashSet::from([allowed_t, named_t])
        );
        assert_eq!(
            named.readable_pipeline_ids(&[named_p]).await?,
            HashSet::from([named_p])
        );
        assert_eq!(
            named
                .readable_pipeline_ids(&[allowed_p, named_p, secret_p])
                .await?,
            HashSet::from([allowed_p, named_p])
        );

        // Cache debug + keep_readable_writes empty fast path.
        let cache = ReadableCache::new(&named);
        assert!(format!("{cache:?}").contains("ReadableCache"));
        assert!(keep_readable_writes(Vec::new(), Some(&named))
            .await?
            .is_empty());

        // ScopedReader column mappings, column order, dashboards, and empty-id short-circuits.
        let mut memory = MemoryGraph::default();
        memory
            .column_orders
            .insert(allowed_t, vec!["id".to_string()]);
        memory
            .column_orders
            .insert(secret_t, vec!["ssn".to_string()]);
        let pair_ok = TablePair {
            upstream: allowed_t,
            downstream: named_t,
        };
        let pair_secret = TablePair {
            upstream: allowed_t,
            downstream: secret_t,
        };
        memory.column_rows.push(ColumnRow {
            pair: pair_ok,
            mappings: json!([{"upstreamColumn": "id", "downstreamColumn": "order_id"}]),
            data_pipeline_id: Some(named_p),
        });
        memory.column_rows.push(ColumnRow {
            pair: pair_secret,
            mappings: json!([{"upstreamColumn": "id", "downstreamColumn": "secret_id"}]),
            data_pipeline_id: Some(named_p),
        });

        let scoped = ScopedReader::new(&memory, &named);
        assert!(format!("{scoped:?}").contains("ScopedReader"));
        assert!(scoped.reads_column_order());
        assert_eq!(scoped.read_column_order(allowed_t).await?, vec!["id"]);
        assert!(scoped.read_column_order(secret_t).await?.is_empty());

        // Unreadable pipeline filter returns empty column mappings.
        assert!(scoped
            .read_column_mappings(&[pair_ok], Some(secret_p))
            .await?
            .is_empty());
        // Readable pipeline filters out secret pairs and keeps readable ones.
        let kept_maps = scoped
            .read_column_mappings(&[pair_ok, pair_secret], Some(named_p))
            .await?;
        assert!(kept_maps.contains_key(&pair_ok));
        assert!(!kept_maps.contains_key(&pair_secret));
        assert!(scoped
            .read_column_mappings(&[pair_secret], None)
            .await?
            .is_empty());
        assert!(scoped.read_tables(&[secret_t]).await?.is_empty());
        assert!(scoped.read_pipelines(&[secret_p]).await?.is_empty());
        assert!(scoped.read_open_alert_counts(&[secret_t]).await?.is_empty());
        assert_eq!(
            scoped
                .read_dashboards(&[secret_t], 10, Some(&[secret_t]))
                .await?,
            (Vec::new(), 0)
        );
        Ok(())
    }
}
