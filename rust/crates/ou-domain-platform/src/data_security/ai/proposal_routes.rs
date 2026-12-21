//! `POST /data-security-ai-proposal/:id/{approve,dismiss,undo}` (of Node's `DataSecurityAPI.ts` at
//! `9d77202ce4e`): a proposal of OneUptime AI's approved, dismissed or undone by a person who may
//! read it, each held to the change's own permission and made with their own props
//! ([`super::proposal_actions`]). An owners proposal may be changed first: `changes` names the
//! owners the person approves instead.

use super::proposal_actions::{approve, dismiss, undo, ApproveAsk, Press};
use crate::caller_guard::{page_not_found, CallerGuard};
use crate::security_data::DS_AI_PROPOSAL;
use crate::served_route::{answer, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::response::Response;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// Who may press on a proposal: whoever may read it (`AI_PROPOSAL_PERMISSIONS`); each press then
/// holds the person to the change's own permission.
static GUARD: CallerGuard = DS_AI_PROPOSAL;

/// `/data-security-ai-proposal/:id/:action`: the press its action names; another action is no
/// route.
pub(crate) async fn proposal_action(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    uri: OriginalUri,
    Path(params): Path<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let action = params.get("action").cloned().unwrap_or_default();
    if !matches!(action.as_str(), "approve" | "dismiss" | "undo") {
        return page_not_found(&uri);
    }
    let call = match Call::begin(&GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let press = Press {
        service: &call.service,
        pool: &call.pool,
        clickhouse: call.clickhouse.as_ref(),
        props: &call.props,
        project_id: call.project_id,
        now: call.now,
        code_tasks: call.code_tasks.as_deref(),
        clouds: call.clouds.as_deref(),
        secrets: (call.secrets.0.as_str(), call.secrets.1.as_deref()),
        dashboard: &call.dashboard,
    };
    let proposal_id = json!(call.id);
    let result = match action.as_str() {
        "approve" => {
            approve(
                &press,
                &ApproveAsk {
                    proposal_id,
                    expected_plan_fingerprint: call.body.get("expectedPlanFingerprint").cloned(),
                    expected_approval_step: call.body.get("expectedApprovalStep").cloned(),
                    changes: call.body.get("changes").cloned(),
                },
            )
            .await
        }
        "dismiss" => dismiss(&press, &proposal_id, call.body.get("reason")).await,
        _ => undo(&press, &proposal_id).await,
    };
    answer(result, request_id_of(&headers))
}
