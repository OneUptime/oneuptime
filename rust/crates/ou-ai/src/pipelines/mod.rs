//! AI domain pipelines and HTTP endpoints (`ou-ai`):
//! Ask AI Chat, SRE Investigations, Postmortems & Notes, AI Insights & Exceptions,
//! Auto-Remediation, Security AI, Code-Fix Server APIs, Billing/Usage, LLM Providers,
//! and External MCP Servers.

mod auth;
mod code_fix_execution;
mod code_fix_tasks;
mod domain;
mod insights_remediation;
mod security_and_admin;

pub(crate) use auth::*;
use code_fix_execution::*;
use code_fix_tasks::*;
pub use domain::*;
pub use insights_remediation::*;
use security_and_admin::*;

use crate::ask_ai;
use crate::insight_triage::insight_triage_try_again;
use crate::investigation_card;
use crate::investigation_fix;
use crate::investigation_thread;
use axum::routing::post;
use axum::Router;
use std::sync::Arc;

// ============================================================================
// 3. Complete Axum Router Mounting All Section 4.1 AI Routes
// ============================================================================

/// Constructs the Axum router with all AI domain endpoints from Section 4.1.
pub fn build_pipelines_router(state: Arc<AiState>) -> Router {
    Router::new()
        // Ask AI Chat
        .route("/ai-chat/send-message", post(ask_ai::routes::send_message))
        .route("/ai-chat/providers", post(chat_providers))
        .route(
            "/ai-chat/respond-to-approval",
            post(ask_ai::routes::respond_to_approval),
        )
        .route("/ai-chat/cancel-run", post(ask_ai::routes::cancel_run))
        .route(
            "/ai-chat/message-feedback",
            post(ask_ai::routes::message_feedback),
        )
        .route(
            "/ai-chat/message-test-page",
            post(ask_ai::routes::message_test_page),
        )
        .route(
            "/ai-chat/rename-conversation",
            post(ask_ai::routes::rename_conversation),
        )
        // Ask AI's setup actions, one call each, outside the chat (the MCP server's setup tools)
        .route(
            crate::setup_actions::runner::SETUP_ACTION_RUN_ROUTE,
            post(ask_ai::routes::run_setup_action),
        )
        // SRE Investigations
        // The investigation card of an incident or alert and its buttons (#14462).
        .route(
            "/ai-investigation/incident",
            post(investigation_card::investigation_card_for_incident),
        )
        .route(
            "/ai-investigation/alert",
            post(investigation_card::investigation_card_for_alert),
        )
        .route(
            "/ai-investigation/investigate-now",
            post(investigation_card::investigation_investigate_now),
        )
        .route(
            "/ai-investigation/try-again",
            post(investigation_card::investigation_try_again),
        )
        .route(
            "/ai-investigation/evidence",
            post(investigation_card::investigation_evidence),
        )
        .route(
            "/ai-investigation/verdict",
            post(investigation_card::investigation_verdict),
        )
        .route(
            "/ai-investigation/create-fix-task",
            post(investigation_fix::investigation_create_fix_task),
        )
        .route(
            "/ai-investigation/code-fix-suggestion",
            post(investigation_fix::investigation_code_fix_suggestion),
        )
        .route(
            "/ai-investigation/performance-fix-suggestion",
            post(investigation_fix::investigation_performance_fix_suggestion),
        )
        .route(
            "/ai-investigation/create-performance-fix-task",
            post(investigation_fix::investigation_create_performance_fix_task),
        )
        .route(
            "/ai-investigation/profile-fix-suggestion",
            post(investigation_fix::investigation_profile_fix_suggestion),
        )
        .route(
            "/ai-investigation/create-profile-fix-task",
            post(investigation_fix::investigation_create_profile_fix_task),
        )
        .route(
            "/ai-investigation/telemetry-improvement-suggestion",
            post(investigation_fix::investigation_telemetry_improvement_suggestion),
        )
        .route(
            "/ai-investigation/create-telemetry-improvement-task",
            post(investigation_fix::investigation_create_telemetry_improvement_task),
        )
        .route(
            "/ai-investigation/conversation",
            post(investigation_card::investigation_conversation),
        )
        .route(
            "/ai-investigation/conversation/send-message",
            post(investigation_thread::investigation_conversation_send_message),
        )
        .route(
            "/ai-investigation/conversation/respond-to-approval",
            post(investigation_thread::investigation_conversation_respond_to_approval),
        )
        .route(
            "/ai-investigation/conversation/cancel-run",
            post(investigation_thread::investigation_conversation_cancel_run),
        )
        .route(
            "/ai-first-responder/page-now",
            post(first_responder_page_now),
        )
        // Postmortems & Notes
        .route(
            "/incident/generate-postmortem-from-ai/{incidentId}",
            post(generate_incident_postmortem),
        )
        .route(
            "/incident/generate-note-from-ai/{incidentId}",
            post(generate_incident_note),
        )
        .route(
            "/incident-episode/generate-postmortem-from-ai/{episodeId}",
            post(generate_episode_postmortem),
        )
        .route(
            "/alert/generate-note-from-ai/{alertId}",
            post(generate_alert_note),
        )
        .route(
            "/scheduled-maintenance/generate-note-from-ai/{scheduledMaintenanceId}",
            post(generate_maintenance_note),
        )
        .route(
            "/incident-video-call/{callId}/call-summary",
            post(generate_call_summary),
        )
        // AI Insights & Exceptions
        .route("/ai-insight/verdict", post(ai_insight_verdict))
        .route("/ai-insight/resolve", post(ai_insight_resolve))
        .route("/ai-insight/reopen", post(ai_insight_reopen))
        .route("/ai-insight/triage-run", post(ai_insight_triage_run))
        .route(
            "/ai-insight/triage-try-again",
            post(insight_triage_try_again),
        )
        .route(
            "/ai-insight/deploy-regression-revert",
            post(crate::insights_api::ai_insight_deploy_regression_revert),
        )
        .route(
            "/ai-insight/highlights",
            post(crate::insights_api::ai_insight_highlights),
        )
        // Auto-Remediation: Node's AutoRemediationAPI routes, but for the three a fix's step asks
        // for in the code that declares it with, which are Code's (`code_task`).
        .route("/auto-remediation/approve", post(auto_remediation_approve))
        .route("/auto-remediation/dry-run", post(auto_remediation_dry_run))
        .route("/auto-remediation/dismiss", post(auto_remediation_dismiss))
        .route(
            "/auto-remediation/save-as-runbook",
            post(auto_remediation_save_as_runbook),
        )
        .route(
            "/auto-remediation/try-again",
            post(auto_remediation_try_again),
        )
        .route("/auto-remediation/round", post(auto_remediation_round))
        .route(
            "/auto-remediation/round-try-again",
            post(auto_remediation_round_try_again),
        )
        // Security AI
        .route(
            "/security-case/{caseId}/ai-triage",
            post(security_case_triage),
        )
        .route(
            "/security-case/{caseId}/ai-triage/start",
            post(security_case_triage),
        )
        .route(
            "/security-case/{caseId}/ai-triage/evidence",
            post(security_case_evidence),
        )
        .route(
            "/security-case/{caseId}/ai-response",
            post(security_case_response),
        )
        .route(
            "/security-case/{caseId}/ai-response/start",
            post(security_case_response),
        )
        .route(
            "/security-case/{caseId}/ai-response/take-over",
            post(security_case_take_over),
        )
        .route(
            "/security-case/{caseId}/ai-response/page-now",
            post(security_case_page_now),
        )
        .route(
            "/security-case/{caseId}/ai-response/actions/{actionId}/{decision}",
            post(security_case_action_decision),
        )
        .route("/detection-rule/draft-with-ai", post(detection_rule_draft))
        // Code-Fix Server APIs (17 /api/ai-agent*)
        .route("/api/ai-agent/alive", post(code_fix_alive))
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            post(code_fix_get_pending_count),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post(code_fix_get_pending),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            post(code_fix_update_status),
        )
        .route(
            "/api/ai-agent-task-log/create-log",
            post(code_fix_create_log),
        )
        .route(
            "/api/ai-agent-data/get-exception-details",
            post(code_fix_get_exception_details),
        )
        .route(
            "/api/ai-agent-data/get-code-repositories",
            post(code_fix_get_code_repositories),
        )
        .route(
            "/api/ai-agent-data/get-instrumentation-task-details",
            post(code_fix_get_instrumentation_task_details),
        )
        .route(
            "/api/ai-agent-data/get-github-task-details",
            post(code_fix_get_github_task_details),
        )
        .route(
            "/api/ai-agent-data/get-code-task-details",
            post(code_fix_get_code_task_details),
        )
        .route(
            "/api/ai-agent-data/get-repository-token",
            post(code_fix_get_repository_token),
        )
        .route(
            "/api/ai-agent-data/open-pull-request",
            post(code_fix_open_pr),
        )
        .route(
            "/api/ai-agent-data/record-pull-request",
            post(code_fix_record_pr),
        )
        .route(
            "/api/ai-agent-data/post-github-review",
            post(code_fix_post_github_review),
        )
        .route(
            "/api/ai-agent-data/llm-completion",
            post(code_fix_llm_completion),
        )
        .route(
            "/api/ai-agent-data/get-telemetry-tools",
            post(code_fix_telemetry_tools),
        )
        .route(
            "/api/ai-agent-data/run-telemetry-tool",
            post(code_fix_run_telemetry_tool),
        )
        // Billing, Usage & Provider / External MCP Config
        .route("/ai/recharge", post(ai_recharge))
        .route("/ai/daily-usage", post(ai_daily_usage))
        .route("/llm-provider/global-llms", post(llm_provider_global_llms))
        .route("/llm-provider/test", post(llm_provider_test))
        .route(
            "/llm-observability-connection/test",
            post(crate::insights_api::llm_observability_connection_test),
        )
        .route(
            "/llm-observability-connection/{id}/read-now",
            post(crate::insights_api::llm_observability_connection_read_now),
        )
        .route("/external-mcp-server/test", post(external_mcp_server_test))
        .with_state(state)
}

/// Constructs the Axum router mounting all AI pipeline routes at their Node
/// `/api/...` paths without duplicating routes owned by [`crate::api::build_ai_api_router`]
/// (`/api/ai-chat/providers`, `/api/ai/recharge`, `/api/ai/daily-usage`,
/// `/api/llm-provider/global-llms`), `ou-domain-incidents`
/// (`/api/incident/generate-*-from-ai/*`, `/api/incident-episode/generate-postmortem-from-ai/*`,
/// `/api/alert/generate-note-from-ai/*`, `/api/incident-video-call/*/call-summary`), or
/// `ou-domain-platform` (`/api/scheduled-maintenance/generate-note-from-ai/*`,
/// `/api/security-case/*/ai-*`, `/api/detection-rule/draft-with-ai`).
pub fn build_app_pipelines_router(state: Arc<AiState>) -> Router {
    let mut enforced = (*state).clone();
    enforced.require_auth = true;
    let state = Arc::new(enforced);
    let nested_api = Router::new()
        // Ask AI Chat (except /ai-chat/providers, owned by api::build_ai_api_router)
        .route("/ai-chat/send-message", post(ask_ai::routes::send_message))
        .route(
            "/ai-chat/respond-to-approval",
            post(ask_ai::routes::respond_to_approval),
        )
        .route("/ai-chat/cancel-run", post(ask_ai::routes::cancel_run))
        .route(
            "/ai-chat/message-feedback",
            post(ask_ai::routes::message_feedback),
        )
        .route(
            "/ai-chat/message-test-page",
            post(ask_ai::routes::message_test_page),
        )
        .route(
            "/ai-chat/rename-conversation",
            post(ask_ai::routes::rename_conversation),
        )
        // Ask AI's setup actions, one call each, outside the chat (the MCP server's setup tools)
        .route(
            crate::setup_actions::runner::SETUP_ACTION_RUN_ROUTE,
            post(ask_ai::routes::run_setup_action),
        )
        // SRE Investigations
        // The investigation card of an incident or alert and its buttons (#14462).
        .route(
            "/ai-investigation/incident",
            post(investigation_card::investigation_card_for_incident),
        )
        .route(
            "/ai-investigation/alert",
            post(investigation_card::investigation_card_for_alert),
        )
        .route(
            "/ai-investigation/investigate-now",
            post(investigation_card::investigation_investigate_now),
        )
        .route(
            "/ai-investigation/try-again",
            post(investigation_card::investigation_try_again),
        )
        .route(
            "/ai-investigation/evidence",
            post(investigation_card::investigation_evidence),
        )
        .route(
            "/ai-investigation/verdict",
            post(investigation_card::investigation_verdict),
        )
        .route(
            "/ai-investigation/create-fix-task",
            post(investigation_fix::investigation_create_fix_task),
        )
        .route(
            "/ai-investigation/code-fix-suggestion",
            post(investigation_fix::investigation_code_fix_suggestion),
        )
        .route(
            "/ai-investigation/performance-fix-suggestion",
            post(investigation_fix::investigation_performance_fix_suggestion),
        )
        .route(
            "/ai-investigation/create-performance-fix-task",
            post(investigation_fix::investigation_create_performance_fix_task),
        )
        .route(
            "/ai-investigation/profile-fix-suggestion",
            post(investigation_fix::investigation_profile_fix_suggestion),
        )
        .route(
            "/ai-investigation/create-profile-fix-task",
            post(investigation_fix::investigation_create_profile_fix_task),
        )
        .route(
            "/ai-investigation/telemetry-improvement-suggestion",
            post(investigation_fix::investigation_telemetry_improvement_suggestion),
        )
        .route(
            "/ai-investigation/create-telemetry-improvement-task",
            post(investigation_fix::investigation_create_telemetry_improvement_task),
        )
        .route(
            "/ai-investigation/conversation",
            post(investigation_card::investigation_conversation),
        )
        .route(
            "/ai-investigation/conversation/send-message",
            post(investigation_thread::investigation_conversation_send_message),
        )
        .route(
            "/ai-investigation/conversation/respond-to-approval",
            post(investigation_thread::investigation_conversation_respond_to_approval),
        )
        .route(
            "/ai-investigation/conversation/cancel-run",
            post(investigation_thread::investigation_conversation_cancel_run),
        )
        .route(
            "/ai-first-responder/page-now",
            post(first_responder_page_now),
        )
        // AI Insights & Exceptions
        .route("/ai-insight/verdict", post(ai_insight_verdict))
        .route("/ai-insight/resolve", post(ai_insight_resolve))
        .route("/ai-insight/reopen", post(ai_insight_reopen))
        .route("/ai-insight/triage-run", post(ai_insight_triage_run))
        .route(
            "/ai-insight/triage-try-again",
            post(insight_triage_try_again),
        )
        .route(
            "/ai-insight/deploy-regression-revert",
            post(crate::insights_api::ai_insight_deploy_regression_revert),
        )
        .route(
            "/ai-insight/highlights",
            post(crate::insights_api::ai_insight_highlights),
        )
        // Auto-Remediation: Node's AutoRemediationAPI routes, but for the three a fix's step asks
        // for in the code that declares it with, which are Code's (`code_task`).
        .route("/auto-remediation/approve", post(auto_remediation_approve))
        .route("/auto-remediation/dry-run", post(auto_remediation_dry_run))
        .route("/auto-remediation/dismiss", post(auto_remediation_dismiss))
        .route(
            "/auto-remediation/save-as-runbook",
            post(auto_remediation_save_as_runbook),
        )
        .route(
            "/auto-remediation/try-again",
            post(auto_remediation_try_again),
        )
        .route("/auto-remediation/round", post(auto_remediation_round))
        .route(
            "/auto-remediation/round-try-again",
            post(auto_remediation_round_try_again),
        )
        // Provider / external MCP tests
        .route("/llm-provider/test", post(llm_provider_test))
        .route(
            "/llm-observability-connection/test",
            post(crate::insights_api::llm_observability_connection_test),
        )
        .route(
            "/llm-observability-connection/{id}/read-now",
            post(crate::insights_api::llm_observability_connection_read_now),
        )
        .route("/external-mcp-server/test", post(external_mcp_server_test));

    // Code-Fix Server APIs already carry their `/api/` prefix.
    let agent_api = Router::new()
        .route("/api/ai-agent/alive", post(code_fix_alive))
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            post(code_fix_get_pending_count),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post(code_fix_get_pending),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            post(code_fix_update_status),
        )
        .route(
            "/api/ai-agent-task-log/create-log",
            post(code_fix_create_log),
        )
        .route(
            "/api/ai-agent-data/get-exception-details",
            post(code_fix_get_exception_details),
        )
        .route(
            "/api/ai-agent-data/get-code-repositories",
            post(code_fix_get_code_repositories),
        )
        .route(
            "/api/ai-agent-data/get-instrumentation-task-details",
            post(code_fix_get_instrumentation_task_details),
        )
        .route(
            "/api/ai-agent-data/get-github-task-details",
            post(code_fix_get_github_task_details),
        )
        .route(
            "/api/ai-agent-data/get-code-task-details",
            post(code_fix_get_code_task_details),
        )
        .route(
            "/api/ai-agent-data/get-repository-token",
            post(code_fix_get_repository_token),
        )
        .route(
            "/api/ai-agent-data/open-pull-request",
            post(code_fix_open_pr),
        )
        .route(
            "/api/ai-agent-data/record-pull-request",
            post(code_fix_record_pr),
        )
        .route(
            "/api/ai-agent-data/post-github-review",
            post(code_fix_post_github_review),
        )
        .route(
            "/api/ai-agent-data/llm-completion",
            post(code_fix_llm_completion),
        )
        .route(
            "/api/ai-agent-data/get-telemetry-tools",
            post(code_fix_telemetry_tools),
        )
        .route(
            "/api/ai-agent-data/run-telemetry-tool",
            post(code_fix_run_telemetry_tool),
        );

    Router::new()
        .nest("/api", nested_api)
        .merge(agent_api)
        .with_state(state)
}

// --- Ask AI Chat handlers ---
