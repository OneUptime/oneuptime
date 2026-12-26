//! Data Observability's lineage: a table's drawing several steps each way, a pipeline's, and
//! drawing more of either where it is (Node's `DataTableLineage.ts` and its types, at
//! `9d77202ce4e`).
//!
//! Every read is the project's own, and only of what the drawing's reader may read: a role
//! limited to what its members own, or to some labels, reads the tables and pipelines its grants
//! reach, and is never told of another - not by name, not on an arrow, not in a count
//! ([`readable`]). A caller whose grants narrow nothing reads the whole project, as OneUptime
//! does. A table's open alerts are counted with the privacy of the drawing's reader.

/// Lineage source for view definitions (`DataAssetLineageSource.ViewDefinition`).
pub const VIEW_DEFINITION_SOURCE: &str = "View Definition";
/// Lineage source for database query history (`DataAssetLineageSource.QueryHistory`).
pub const QUERY_HISTORY_SOURCE: &str = "Query History";

pub mod alert;
pub mod answer;
pub mod expand;
pub mod graph;
pub(crate) mod investigated_alert;
pub mod map;
pub mod map_choice;
#[cfg(test)]
pub(crate) mod memory;
pub mod readable;
pub mod reader;
pub mod routes;
#[cfg(test)]
mod tests;
pub mod types;

pub use ou_db_pg::column_lineage as columns;

use crate::data_observability::lineage::expand::{read_card_id, CardKind, ExpandRequest};
use crate::data_observability::lineage::graph::{
    build_expansion, build_pipeline, build_table, TableDrawing,
};
use crate::data_observability::lineage::readable::{Readable, ScopeReadable, ScopedReader};
use crate::data_observability::lineage::reader::{LineageReader, PgLineageReader};
use crate::data_observability::lineage::types::{LineageExpansion, TableLineage};
use crate::data_observability::read_scope::ReadScope;
use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, PgService};
use sqlx::PgPool;
use uuid::Uuid;

/// Where a caller's drawings read from: the project's rows, as their scope narrows them.
#[derive(Debug)]
pub struct LineageDesk<'a> {
    /// The records' service: what the caller may read, and their alerts' privacy.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// The caller's scope.
    pub scope: &'a ReadScope<'a>,
}

impl<'a> LineageDesk<'a> {
    pub(crate) fn base(&self) -> PgLineageReader<'a> {
        PgLineageReader {
            service: self.service,
            pool: self.pool,
            project_id: self.scope.project_id,
            reader: Some(self.scope.reader()),
        }
    }

    fn readable(&self) -> ScopeReadable<'a> {
        ScopeReadable {
            service: self.service,
            scope: self.scope,
        }
    }

    /// A table's lineage, for its reader (`DataTableLineageReader.read`): none when the table is
    /// not one of the project's, or not theirs to read.
    pub async fn table(
        &self,
        data_asset_id: Uuid,
        asked: &TableDrawing,
        now: DateTime<Utc>,
    ) -> Result<Option<TableLineage>, DbError> {
        let base = self.base();
        if self.scope.is_whole_project() {
            return build_table(&base, data_asset_id, asked, now).await;
        }
        let readable = self.readable();
        let scoped = ScopedReader::new(&base, &readable);
        build_table(&scoped, data_asset_id, asked, now).await
    }

    /// A pipeline's lineage, for its reader (`DataTableLineageReader.readPipeline`): none when the
    /// pipeline is not one of the project's, or not theirs to read.
    pub async fn pipeline(
        &self,
        data_pipeline_id: Uuid,
        asked: &TableDrawing,
        now: DateTime<Utc>,
    ) -> Result<Option<TableLineage>, DbError> {
        let base = self.base();
        if self.scope.is_whole_project() {
            return build_pipeline(&base, data_pipeline_id, asked, None, now).await;
        }
        let readable = self.readable();
        let scoped = ScopedReader::new(&base, &readable);
        build_pipeline(&scoped, data_pipeline_id, asked, None, now).await
    }

    /// The next tables a card does not draw, for its reader (`DataTableLineageReader.expand`):
    /// none when the card's table, or the drawing's pipeline, is not one of the project's, or not
    /// theirs to read.
    pub async fn expand(
        &self,
        request: &ExpandRequest,
        now: DateTime<Utc>,
    ) -> Result<Option<LineageExpansion>, DbError> {
        let base = self.base();
        if self.scope.is_whole_project() {
            return build_expansion(&base, request, now).await;
        }
        let readable = self.readable();
        let Some(request) = keep_readable_request(request, &readable).await? else {
            return Ok(None);
        };
        let scoped = ScopedReader::new(&base, &readable);
        build_expansion(&scoped as &dyn LineageReader, &request, now).await
    }
}

/// A request to draw more, as its reader may ask it (`keepReadableRequest`): a drawing is theirs
/// only when its own card, and the card pressed, are ones they may read - else nothing was found -
/// and of the tables it names as drawn, the ones they may read: a table they may not read is never
/// placed, so no arrow is drawn to it, and no dashboard is counted reading it.
pub async fn keep_readable_request(
    request: &ExpandRequest,
    readable: &dyn Readable,
) -> Result<Option<ExpandRequest>, DbError> {
    for node_id in [&request.focus_node_id, &request.node_id] {
        let Some((kind, id)) = read_card_id(node_id) else {
            return Ok(None);
        };
        let found = match kind {
            CardKind::Pipeline => readable.readable_pipeline_ids(&[id]).await?,
            CardKind::Table => readable.readable_table_ids(&[id]).await?,
        };
        if !found.contains(&id) {
            return Ok(None);
        }
    }
    let ids: Vec<Uuid> = request
        .tables
        .iter()
        .map(|table| table.data_asset_id)
        .collect();
    let readable_ids = readable.readable_table_ids(&ids).await?;
    let mut kept = request.clone();
    kept.tables
        .retain(|table| readable_ids.contains(&table.data_asset_id));
    Ok(Some(kept))
}
