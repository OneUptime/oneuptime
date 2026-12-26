//! Axum handlers for the five telemetry `DataStoreFinding` action routes (Node's
//! `DataSecurityAPI.ts` at `9d77202ce4e`):
//!
//! - `POST /data-store-finding/:id/occurrences`
//! - `POST /data-store-finding/:id/scrub`
//! - `POST /data-store-finding/:id/scrub-impact`
//! - `POST /data-store-finding/:id/drop-metric`
//! - `POST /data-store-finding/:id/drop-metric-impact`

use super::metric_drop::{drop_metric, get_drop_metric_impact};
use super::occurrences::get_finding_occurrences;
use super::scrub_it::{assert_caller_reads_finding, get_scrub_impact, scrub_finding};
use crate::security_data::{DS_DROP_METRIC, DS_DROP_METRIC_IMPACT, DS_OCCURRENCES, DS_SCRUB};
use crate::served_route::{answer, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::response::Response;
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::DbError;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

fn finding_id(call: &Call) -> Result<Uuid, DbError> {
    if !is_js_uuid(&call.id) {
        return Err(DbError::BadData("Not found.".to_string()));
    }
    Uuid::parse_str(&call.id).map_err(|_| DbError::BadData("Not found.".to_string()))
}

fn to_value<T: serde::Serialize>(res: Result<T, DbError>) -> Result<Value, DbError> {
    res.and_then(|v| serde_json::to_value(v).map_err(|e| DbError::Database(e.to_string())))
}

/// `POST /data-store-finding/:id/occurrences`.
pub(crate) async fn finding_occurrences(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&DS_OCCURRENCES, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        let id = finding_id(&call)?;
        assert_caller_reads_finding(&call.service, call.project_id, id, &call.props).await?;
        get_finding_occurrences(
            &call.pool,
            call.clickhouse.as_ref(),
            call.project_id,
            id,
            &call.props,
            call.now,
        )
        .await
    }
    .await;
    answer(to_value(result), request_id_of(&headers))
}

/// `POST /data-store-finding/:id/scrub`.
pub(crate) async fn finding_scrub(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&DS_SCRUB, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        let id = finding_id(&call)?;
        scrub_finding(
            &call.pool,
            &call.service,
            call.clickhouse.as_ref(),
            call.project_id,
            id,
            &call.props,
            &call.secrets.0,
            call.now,
        )
        .await
    }
    .await;
    answer(to_value(result), request_id_of(&headers))
}

/// `POST /data-store-finding/:id/scrub-impact`.
pub(crate) async fn finding_scrub_impact(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&DS_SCRUB, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        let id = finding_id(&call)?;
        get_scrub_impact(
            &state,
            &call.pool,
            &call.service,
            call.clickhouse.as_ref(),
            call.project_id,
            id,
            &call.props,
            &call.secrets.0,
            call.now,
        )
        .await
    }
    .await;
    answer(to_value(result), request_id_of(&headers))
}

/// `POST /data-store-finding/:id/drop-metric`.
pub(crate) async fn finding_drop_metric(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&DS_DROP_METRIC, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        // Match Node: confirmDataLoss is checked before reading the finding.
        let confirm = call.body.get("confirmDataLoss").and_then(Value::as_bool) == Some(true);
        if !confirm {
            return Err(DbError::BadData(
                super::metric_drop::CONFIRM_DATA_LOSS_MESSAGE.to_string(),
            ));
        }
        let id = finding_id(&call)?;
        drop_metric(
            &call.pool,
            &call.service,
            call.project_id,
            id,
            confirm,
            &call.props,
        )
        .await
    }
    .await;
    answer(to_value(result), request_id_of(&headers))
}

/// `POST /data-store-finding/:id/drop-metric-impact`.
pub(crate) async fn finding_drop_metric_impact(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let call = match Call::begin(&DS_DROP_METRIC_IMPACT, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let result = async {
        let id = finding_id(&call)?;
        get_drop_metric_impact(
            &call.pool,
            &call.service,
            call.clickhouse.as_ref(),
            call.project_id,
            id,
            &call.props,
            call.now,
        )
        .await
    }
    .await;
    answer(to_value(result), request_id_of(&headers))
}
