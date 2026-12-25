//! LLM provider connection tests and external MCP server connection checks.

use super::*;
use crate::external_mcp::access::server_to_test as external_mcp_server_to_test;
use crate::external_mcp::check::{record_connection, run_connection_check};
use crate::llm::{
    build_llm_ssrf_policy_for_deployment, format_egress_refusal, LLMClient, LlmError,
};
use crate::provider_test::{
    describe_test_failure, provider_id_of, provider_test_config, provider_to_test,
    test_llm_provider, LlmProviderTestFailure, LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE,
};
use crate::AiError;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::Json;
use ou_db_pg::trial_features::{assert_may_use, TrialHeldBackFeature};
use serde_json::{Map, Value};
use std::sync::Arc;

pub(super) const CODE_AGENT_COMMAND_TOOL_NAME: &str = "run_command";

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
    // The address is checked before anything is sent (as since #14325): matching Node's
    // DataSourceEgressGuard, self-hosted installs allow RFC1918 private networks for project
    // LLM providers while SaaS / DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true restricts private
    // networks to global providers; loopback and metadata addresses are always refused (#16577).
    let config = provider_test_config(&provider)?;
    let endpoint = LLMClient::resolve_endpoint_url(&config)?;
    let policy = build_llm_ssrf_policy_for_deployment(
        config.is_global_provider,
        state.block_private_addresses,
        Vec::new(),
    );
    let refusal = provider_address_refusal(state.dns_lookup.as_ref(), &endpoint, &policy).await;
    if let Some(refusal) = refusal {
        // Refused before anything was sent: no exchange to show.
        return Ok(LlmProviderTestFailure::Failed {
            message: describe_test_failure(
                &LlmError::SsrfBlocked(format_egress_refusal(config.llm_type, &refusal)),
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
