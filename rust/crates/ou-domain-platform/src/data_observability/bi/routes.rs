//! The BI tools' routes (Node's `DataObservabilityAPI.ts`, at `9d77202ce4e`): Read Now, which
//! reads a tool's dashboards and says how it went, and the monitor that alerts on a Power BI
//! tool's failed refreshes, made, brought in step or removed as the tool says.

use crate::caller_guard::CallerGuard;
use crate::data_observability::bi::refresh_alert::BI_TOOL_NOT_FOUND;
use crate::data_observability::bi::server_bi_transport;
use crate::data_observability::bi::sync::{sync_bi_connection, BiReads};
use crate::data_observability::read_scope::db;
use crate::data_observability::set_up_on_save::RecordKind;
use crate::security_data::{DO_CONNECT, DO_OPERATE_BY_KEY};
use crate::served_route::{answer, route, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use ou_db_pg::trial_features::TrialHeldBackFeature;
use ou_db_pg::DbError;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// `POST /data-observability/bi-connections/:id/sync`: the tool's dashboards read now, and how
/// the read went - its dashboards, the watched tables they read, or why it failed. Written out
/// rather than with `route!`, for the way out to the tool the server holds.
async fn sync_bi_tool(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    static GUARD: CallerGuard = DO_CONNECT;
    let call = match Call::begin(&GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let transport = state
        .bi_transport
        .clone()
        .unwrap_or_else(|| server_bi_transport(&state.config));
    let read = async {
        call.assert_may_use(TrialHeldBackFeature::BiConnections)
            .await?;
        let id = call.path_id("Not found.")?;
        let known: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataBiConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(call.project_id)
        .fetch_optional(&call.pool)
        .await
        .map_err(db)?;
        let Some(id) = known else {
            return Err(DbError::BadData(BI_TOOL_NOT_FOUND.to_string()));
        };
        let reads = BiReads {
            service: &call.service,
            pool: &call.pool,
            transport: transport.as_ref(),
            trial_gate: call.trial_gate.as_ref(),
        };
        let result = sync_bi_connection(reads, id, call.now).await?;
        Ok(result.to_json())
    };
    answer(read.await, request_id_of(&headers))
}

route!(
    /// `POST /data-observability/bi-connections/:id/refresh-alert`: the tool's monitor on failed
    /// refreshes made, brought in step or removed as the tool says, as the caller.
    sync_refresh_alert,
    DO_OPERATE_BY_KEY,
    |call| {
        let id = call.path_id("Not found.")?;
        let tool = call.set_up(RecordKind::BiTool, id).await?;
        Ok(json!({ "monitorId": tool.get("refreshMonitorId") }))
    }
);

/// The BI tools' routes this server serves.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(
            "/data-observability/bi-connections/{id}/sync",
            post(sync_bi_tool),
        )
        .route(
            "/data-observability/bi-connections/{id}/refresh-alert",
            post(sync_refresh_alert),
        )
}
