//! The Meraki side of the Traffic pages (`/network-traffic/usage-*`), answered by
//! `network_traffic::usage` as Node's `NetworkTrafficUsageSummary.ts` answered it.

use crate::caller::RequestCaller;
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::Json;
use serde_json::Value;
use std::sync::Arc;

/// `POST /network-traffic/usage-summary`
pub async fn network_traffic_usage_summary(
    State(state): State<Arc<AnalyticsApiState>>,
    caller: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, AnalyticsApiError> {
    crate::network_traffic::usage::summary(&state, &caller, &raw_body)
        .await
        .map(Json)
}

/// `POST /network-traffic/usage-list`
pub async fn network_traffic_usage_list(
    State(state): State<Arc<AnalyticsApiState>>,
    caller: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, AnalyticsApiError> {
    crate::network_traffic::usage::list(&state, &caller, &raw_body)
        .await
        .map(Json)
}
