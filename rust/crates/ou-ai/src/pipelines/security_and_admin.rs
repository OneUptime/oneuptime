//! Security case AI, detection rule drafts, AI billing, LLM provider tests, and external MCP checks.

use super::*;
use crate::api::NOT_AUTHORIZED_FOR_PROJECT_MESSAGE;
use crate::external_mcp::access::server_to_test as external_mcp_server_to_test;
use crate::external_mcp::check::{record_connection, run_connection_check};
use crate::governance::{
    AIRunPrivacyFilter, ReadAudience, AI_DETECTION_RULE_DRAFT_FEATURE,
    AI_SECURITY_CASE_TRIAGE_FEATURE,
};
use crate::llm::{LLMClient, LlmError};
use crate::provider_test::{
    describe_test_failure, provider_id_of, provider_test_config, provider_to_test,
    test_llm_provider, LlmProviderTestFailure, LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE,
};
use crate::AiError;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::Json;
use chrono::Utc;
use ou_db_pg::trial_features::{assert_may_use, TrialHeldBackFeature};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

pub(super) async fn security_case_triage(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            Some(&body),
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
        if !existing.project_id.eq_ignore_ascii_case(&project_id) {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
    }
    // Enforce strict security-case privacy boundary (`postsOnlyWhereTheSubjectIsRead = true`)
    let subject_aud =
        ReadAudience::restricted(vec![format!("case:{case_id}")], Vec::new(), Vec::new());
    // The triage posts only to the case itself, which may always be posted
    // to: there is nothing for `may_post_to` to refuse here.
    let privacy = AIRunPrivacyFilter::for_security_case(subject_aud);
    let summary = state
        .generate_text(
            &project_id,
            AI_SECURITY_CASE_TRIAGE_FEATURE,
            &format!("Triage security case {case_id}"),
            None,
            None,
        )
        .await?;
    state
        .pipeline_store
        .record_security_case_triage(&case_id, &project_id, &summary, opt_str(&body, "aiVerdict"))
        .await?;
    Ok(Json(json!({
        "caseId": case_id,
        "postsOnlyWhereTheSubjectIsRead": privacy.posts_only_where_the_subject_is_read,
        "summary": summary
    })))
}

pub(super) async fn security_case_evidence(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, None).await?;
    let rec = state.pipeline_store.get_security_case_ai(&case_id).await?;
    if let Some(ref existing) = rec {
        authorize_resource_project(
            None,
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Read,
        )?;
    } else {
        authorize_optional_project(None, caller.as_ref(), PipelineAccess::Read)?;
    }
    let has_triage = rec.is_some_and(|r| !r.triage_summary.is_empty());
    let evidence = state
        .pipeline_store
        .list_security_case_evidence(&case_id)
        .await?;
    Ok(Json(
        json!({ "caseId": case_id, "hasTriage": has_triage, "evidence": evidence }),
    ))
}

pub(super) async fn security_case_response(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            Some(&body),
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
        if !existing.project_id.eq_ignore_ascii_case(&project_id) {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
    }
    let plan = state
        .generate_text(
            &project_id,
            AI_SECURITY_CASE_TRIAGE_FEATURE,
            &format!("Plan response for security case {case_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "caseId": case_id, "responsePlan": plan })))
}

pub(super) async fn security_case_take_over(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, None).await?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            None,
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
    } else if let Some(props) = caller.as_ref() {
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| AiError::BadData("projectId is required".to_string()))?;
        authorize_project(props, &project_id, PipelineAccess::Write)?;
        return Err(AiError::NotFound(format!(
            "security case '{case_id}' not found"
        )));
    }
    let acting_user = caller.as_ref().and_then(|c| c.user_id.as_deref());
    state
        .pipeline_store
        .take_over_security_case(&case_id, acting_user)
        .await?;
    Ok(Json(json!({ "caseId": case_id, "takenOver": true })))
}

pub(super) async fn security_case_page_now(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, None).await?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            None,
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
    } else if let Some(props) = caller.as_ref() {
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| AiError::BadData("projectId is required".to_string()))?;
        authorize_project(props, &project_id, PipelineAccess::Write)?;
        return Err(AiError::NotFound(format!(
            "security case '{case_id}' not found"
        )));
    }
    let acting_user = caller.as_ref().and_then(|c| c.user_id.as_deref());
    state
        .pipeline_store
        .page_now_security_case(&case_id, acting_user)
        .await?;
    Ok(Json(json!({ "caseId": case_id, "paged": true })))
}

pub(super) async fn security_case_action_decision(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path((case_id, action_id, decision)): Path<(String, String, String)>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, None).await?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            None,
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
    } else if let Some(props) = caller.as_ref() {
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| AiError::BadData("projectId is required".to_string()))?;
        authorize_project(props, &project_id, PipelineAccess::Write)?;
        return Err(AiError::NotFound(format!(
            "security case '{case_id}' not found"
        )));
    }
    if !matches!(decision.as_str(), "approve" | "reject") {
        return Err(AiError::BadData(
            "decision must be 'approve' or 'reject'".to_string(),
        ));
    }
    let acting_user = caller.as_ref().and_then(|c| c.user_id.as_deref());
    state
        .pipeline_store
        .decide_security_case_ai_action(&case_id, &action_id, &decision, acting_user)
        .await?;
    Ok(Json(json!({
        "caseId": case_id,
        "actionId": action_id,
        "decision": decision
    })))
}

pub(super) async fn detection_rule_draft(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let desc = opt_str(&body, "description")
        .ok_or_else(|| AiError::BadData("description is required".to_string()))?;
    let draft = state
        .generate_text(
            &project_id,
            AI_DETECTION_RULE_DRAFT_FEATURE,
            desc,
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "draft": draft })))
}

// --- Code-Fix Server APIs (constant-time AIAgent + Runner auth & run-ownership) ---

pub(super) const CODE_AGENT_COMMAND_TOOL_NAME: &str = "run_command";

pub(super) async fn ai_recharge(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id =
        require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Billing)?;
    let amount_cents = body
        .get("amountUsdCents")
        .and_then(Value::as_i64)
        .filter(|&a| a > 0)
        .ok_or_else(|| AiError::BadData("positive amountUsdCents is required".to_string()))?;
    if let Some(ref live_billing) = state.live_billing {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
        let new_balance = live_billing
            .recharge_balance(project_uuid, (amount_cents as f64) / 100.0)
            .await?;
        return Ok(Json(json!({
            "billing": {
                "projectId": project_id,
                "balanceUsdCents": new_balance,
            }
        })));
    }
    let updated = state.billing.manual_recharge(&project_id, amount_cents)?;
    Ok(Json(json!({ "billing": updated })))
}

pub(super) async fn ai_daily_usage(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Read)?;
    let snap = state.daily_usage.snapshot(&project_id, Utc::now());
    Ok(Json(json!({ "usage": snap })))
}

pub(super) async fn llm_provider_global_llms(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, AiError> {
    let _caller = authenticate_user(&state, &headers, None).await?;
    let list = state.pipeline_store.list_global_llms().await?;
    Ok(Json(json!({ "globalLlms": list })))
}

/// `POST /llm-provider/test` (Node's `LlmProviderAPI`): the provider named by `llmProviderId`,
/// loaded with its key once the caller may change it, asked for a tool call (then a plain
/// answer), then its Fast Model Name.
pub(super) async fn llm_provider_test(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<axum::response::Response, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    provider_id_of(&body)?;
    let Some(store) = &state.llm_provider_store else {
        return Err(AiError::BadData(
            LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE.to_string(),
        ));
    };
    let provider = provider_to_test(store.as_ref(), caller.as_ref(), &body).await?;
    // A provider the project added is called at the host its members chose: held back from a
    // trial without a card (`ou_db_pg::trial_features`). OneUptime's own provider is not.
    if let (Some(props), Some(owner)) = (caller.as_ref(), provider.project_id) {
        assert_may_use(
            state.trial_gate.as_ref(),
            Some(&owner.to_string()),
            TrialHeldBackFeature::LlmProviders,
            props,
        )
        .await?;
    }
    // The address is checked before anything is sent (as since #14325): a project's provider
    // may not reach a private, loopback or metadata address, and the model client checks it
    // again on the pinned connection.
    let config = provider_test_config(&provider)?;
    let endpoint = LLMClient::resolve_endpoint_url(&config)?;
    if let Err(refusal) = validate_ssrf_url(
        state.dns_lookup.as_ref(),
        &endpoint,
        config.is_global_provider,
        "LLM provider URL",
    )
    .await
    {
        // Refused before anything was sent: no exchange to show.
        return Ok(LlmProviderTestFailure::Failed {
            message: describe_test_failure(
                &LlmError::SsrfBlocked(refusal.to_string()),
                config.llm_type,
            ),
            exchanges: Vec::new(),
        }
        .into_response());
    }
    Ok(
        match test_llm_provider(state.llm_backend.as_ref(), &provider).await {
            Ok(answer) => Json(answer).into_response(),
            Err(failure) => failure.into_response(),
        },
    )
}

/// `POST /external-mcp-server/test` (Node's `ExternalMcpServerAPI`): the server named by
/// `externalMcpServerId`, once the caller may change it, connected to as an investigation
/// would connect to it, its tools listed; what the test found is answered and kept on its row.
pub(super) async fn external_mcp_server_test(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<axum::response::Response, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let store = state.external_mcp_store.as_deref();
    let server = external_mcp_server_to_test(store, caller.as_ref(), &body).await?;
    let Some(store) = store else {
        return Err(AiError::Internal(
            "No store of MCP servers is configured.".to_string(),
        ));
    };
    let mut settings = state.external_mcp_settings.clone();
    settings.egress.dns = Arc::clone(&state.dns_lookup);
    let check = match run_connection_check(store, &server, &settings).await {
        Ok(check) => check,
        // Settings OneUptime cannot read fail before the test, as Node's route hands them to
        // its error handler: an unexplained server error, the detail kept in the log.
        Err(failure) => {
            let wire = ou_base_api::router::route_error_answer(
                &ou_db_pg::DbError::Database(failure.message),
                None,
            );
            let status = axum::http::StatusCode::from_u16(wire.status)
                .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
            return Ok((status, Json(Value::Object(wire.body))).into_response());
        }
    };
    record_connection(store, &server, &check).await;
    let answer = serde_json::to_value(&check)
        .map_err(|error| AiError::Internal(format!("The test could not be answered: {error}")))?;
    Ok(Json(answer).into_response())
}
