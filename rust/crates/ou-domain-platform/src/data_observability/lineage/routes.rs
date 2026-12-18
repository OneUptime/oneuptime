//! Data Observability's lineage routes (Node's `DataObservabilityAPI.ts`, at `9d77202ce4e`): a
//! table's lineage several steps each way, a pipeline's, and the next tables a card of either
//! drawing does not draw. Each is read-only, so a build in CI can ask what a change reaches with
//! a project API key, and each reads only what its caller may read.

use crate::data_observability::lineage::expand::read_expand_request;
use crate::data_observability::lineage::graph::TableDrawing;
use crate::data_observability::lineage::types::{
    read_lineage_depth, DEFAULT_DATA_LINEAGE_DEPTH, DEFAULT_DATA_PIPELINE_LINEAGE_DEPTH,
};
use crate::data_observability::lineage::LineageDesk;
use crate::data_observability::read_scope::ReadScope;
use crate::security_data::DO_READ_BY_KEY;
use crate::served_route::{route, Call};
use crate::state::PlatformDomainState;
use axum::routing::post;
use axum::Router;
use ou_db_pg::DbError;
use serde_json::Value;
use std::sync::Arc;

impl Call {
    fn lineage_scope(&self) -> Result<ReadScope<'_>, DbError> {
        ReadScope::of(&self.service, self.project_id, &self.props, &self.principal)
    }

    /// What a drawing is asked for: its steps, `fallback` unless the body says, and its columns
    /// only when asked.
    fn drawing(&self, fallback: i64) -> TableDrawing {
        TableDrawing {
            depth: read_lineage_depth(self.body.get("depth"), fallback),
            with_columns: self.body.get("withColumns") == Some(&Value::Bool(true)),
            ..TableDrawing::default()
        }
    }
}

route!(
    /// `POST /data-observability/tables/lineage`: a table's lineage, with its tables' open alerts
    /// as the caller may see them.
    read_table_lineage,
    DO_READ_BY_KEY,
    |call| {
        let id = call.body_id("dataAssetId", "Name the table by its ID.")?;
        let scope = call.lineage_scope()?;
        let desk = LineageDesk {
            service: &call.service,
            pool: &call.pool,
            scope: &scope,
        };
        match desk
            .table(id, &call.drawing(DEFAULT_DATA_LINEAGE_DEPTH), call.now)
            .await?
        {
            Some(lineage) => Ok(lineage.to_json()),
            None => Err(DbError::BadData("Table not found.".to_string())),
        }
    }
);

route!(
    /// `POST /data-observability/pipelines/lineage`: the tables a pipeline reads and writes, a
    /// step each way unless asked for more.
    read_pipeline_lineage,
    DO_READ_BY_KEY,
    |call| {
        let id = call.body_id("dataPipelineId", "Name the pipeline by its ID.")?;
        let scope = call.lineage_scope()?;
        let desk = LineageDesk {
            service: &call.service,
            pool: &call.pool,
            scope: &scope,
        };
        match desk
            .pipeline(
                id,
                &call.drawing(DEFAULT_DATA_PIPELINE_LINEAGE_DEPTH),
                call.now,
            )
            .await?
        {
            Some(lineage) => Ok(lineage.to_json()),
            None => Err(DbError::BadData("Pipeline not found.".to_string())),
        }
    }
);

route!(
    /// `POST /data-observability/lineage/expand`: the next tables a card of a drawing does not
    /// draw, with the arrows between them and what is drawn - what pressing a card's count asks.
    expand_lineage,
    DO_READ_BY_KEY,
    |call| {
        let request = read_expand_request(&call.body).map_err(DbError::BadData)?;
        let scope = call.lineage_scope()?;
        let desk = LineageDesk {
            service: &call.service,
            pool: &call.pool,
            scope: &scope,
        };
        match desk.expand(&request, call.now).await? {
            Some(expansion) => Ok(expansion.to_json()),
            None if request.node_id.starts_with("pipeline:") => {
                Err(DbError::BadData("Pipeline not found.".to_string()))
            }
            None => Err(DbError::BadData("Table not found.".to_string())),
        }
    }
);

/// The lineage routes this server serves.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(
            "/data-observability/tables/lineage",
            post(read_table_lineage),
        )
        .route(
            "/data-observability/pipelines/lineage",
            post(read_pipeline_lineage),
        )
        .route("/data-observability/lineage/expand", post(expand_lineage))
}
