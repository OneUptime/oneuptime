//! `POST /data-security-actions/run` (Node's `DataSecurityActionAPI.ts` at `9d77202ce4e`).

use super::gates::ActionContext;
use super::runner::run_data_security_action;
use crate::security_data::DATA_SECURITY_ACTION_RUN;
use crate::served_route::{answer, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use std::collections::HashMap;
use std::sync::Arc;

/// `POST /api/data-security-actions/run`: runs one of Ask AI's ten Data Security actions outside
/// the chat, as the caller.
pub(crate) async fn post_run_data_security_action(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let params = HashMap::new();
    let call = match Call::begin(&DATA_SECURITY_ACTION_RUN, &state, &headers, &params, &body).await
    {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let ctx = ActionContext {
        state: &state,
        service: &call.service,
        pool: &call.pool,
        project_id: call.project_id,
        props: &call.props,
    };
    let result = run_data_security_action(&ctx, &call.body)
        .await
        .map(|run| run.to_json());
    answer(result, request_id_of(&headers))
}
