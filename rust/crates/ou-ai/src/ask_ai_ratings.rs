//! How a project's Ask AI answers were rated (`GET /ai-chat/ratings`, #14462; Node's
//! `AIChatAPI` over `ProductFeedbackService.getProjectAskAiRatings`): the last 90 days' helpful
//! and not helpful counts, and what the answers rated down drew on, for the project's owners
//! and admins (Project Settings > AI > AI Results). Never a word of a question or an answer:
//! each conversation is private to the person who had it, so only the thumbs and the names of
//! the tools each answer ran are read.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::api::AUTHENTICATION_REQUIRED_MESSAGE;
use crate::pipelines::{authenticate_user, AiState};
use crate::unified_approval::{
    ApprovalContext, ApprovalError, NOT_A_PROJECT_MEMBER_MESSAGE, PROJECT_ID_REQUIRED_MESSAGE,
};
use crate::AiError;

/// `GET`, under `/api` (`ASK_AI_RATINGS_ROUTE`).
pub const ASK_AI_RATINGS_PATH: &str = "/ai-chat/ratings";
/// How many days back the ratings are read (`ASK_AI_RATINGS_DAYS`).
pub const ASK_AI_RATINGS_DAYS: i64 = 90;
/// How many answers rated down are read for what they drew on (`ASK_AI_RATED_DOWN_SCAN_LIMIT`).
pub const ASK_AI_RATED_DOWN_SCAN_LIMIT: i64 = 1000;
/// Who sees the ratings (`ASK_AI_RATINGS_PERMISSIONS`).
pub const ASK_AI_RATINGS_PERMISSIONS: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];
/// What anyone else is told (`ASK_AI_RATINGS_REFUSED_MESSAGE`).
pub const ASK_AI_RATINGS_REFUSED_MESSAGE: &str = "Only Project Owners and Project Admins see how Ask AI's answers were rated. Ask one of them, or ask for the Project Admin role.";

/// An answer that read OneUptime's documentation (`AskAiSourceOfNoProduct.Docs`).
pub const SOURCE_DOCS: &str = "docs";
/// An answer that read data of no product (`AskAiSourceOfNoProduct.OtherData`).
pub const SOURCE_OTHER_DATA: &str = "other_data";
/// An answer that read nothing (`AskAiSourceOfNoProduct.Nothing`).
pub const SOURCE_NOTHING: &str = "nothing";

/// The tools that read OneUptime's documentation (`ASK_AI_DOCS_TOOL_NAMES`).
const ASK_AI_DOCS_TOOLS: [&str; 3] = ["search_docs", "read_docs", "find_dashboard_page"];

/// The products each Ask AI tool reads or changes (`TOOL_PRODUCTS`): a tool not listed reads
/// data of no product.
const TOOL_PRODUCTS: &[(&str, &[ProductKey])] = &[
    ("query_monitors", &[ProductKey::Monitors]),
    ("who_is_told", &[ProductKey::Monitors]),
    ("set_up_website_monitoring", &[ProductKey::Monitors]),
    ("set_up_monitor", &[ProductKey::Monitors]),
    (
        "set_up_service_monitor",
        &[ProductKey::Monitors, ProductKey::Services],
    ),
    ("query_incidents", &[ProductKey::Incidents]),
    ("search_incidents", &[ProductKey::Incidents]),
    ("get_incident_timeline", &[ProductKey::Incidents]),
    ("create_incident", &[ProductKey::Incidents]),
    ("acknowledge_incident", &[ProductKey::Incidents]),
    ("resolve_incident", &[ProductKey::Incidents]),
    ("add_incident_affected_resources", &[ProductKey::Incidents]),
    ("post_incident_status_update", &[ProductKey::Incidents]),
    ("change_incident_severity", &[ProductKey::Incidents]),
    ("create_incident_note", &[ProductKey::Incidents]),
    ("query_alerts", &[ProductKey::Alerts]),
    ("search_alerts", &[ProductKey::Alerts]),
    ("get_alert_timeline", &[ProductKey::Alerts]),
    ("create_alert", &[ProductKey::Alerts]),
    ("acknowledge_alert", &[ProductKey::Alerts]),
    ("resolve_alert", &[ProductKey::Alerts]),
    ("add_alert_affected_resources", &[ProductKey::Alerts]),
    ("create_alert_note", &[ProductKey::Alerts]),
    ("query_on_call_policies", &[ProductKey::OnCall]),
    ("get_on_call_status", &[ProductKey::OnCall]),
    ("query_on_call_pages", &[ProductKey::OnCall]),
    ("page_on_call_policy", &[ProductKey::OnCall]),
    ("set_up_paging", &[ProductKey::OnCall]),
    ("add_to_on_call_policy", &[ProductKey::OnCall]),
    ("query_status_pages", &[ProductKey::StatusPages]),
    (
        "query_status_page_announcements",
        &[ProductKey::StatusPages],
    ),
    ("publish_status_page", &[ProductKey::StatusPages]),
    ("add_monitors_to_status_page", &[ProductKey::StatusPages]),
    (
        "query_scheduled_maintenance",
        &[ProductKey::ScheduledMaintenance],
    ),
    ("query_slos", &[ProductKey::Slos]),
    ("set_up_slo", &[ProductKey::Slos]),
    ("search_logs", &[ProductKey::Logs]),
    ("log_histogram", &[ProductKey::Logs]),
    ("query_metrics", &[ProductKey::Metrics]),
    ("baseline_anomaly", &[ProductKey::Metrics]),
    ("query_traces", &[ProductKey::Traces]),
    ("get_trace", &[ProductKey::Traces]),
    ("query_feature_flag_impact", &[ProductKey::Traces]),
    ("get_profile_hotspots", &[ProductKey::Profiles]),
    ("compare_profiles", &[ProductKey::Profiles]),
    ("get_profile_function", &[ProductKey::Profiles]),
    ("top_exceptions", &[ProductKey::Exceptions]),
    ("get_data_table_freshness", &[ProductKey::DataObservability]),
    ("get_data_table_lineage", &[ProductKey::DataObservability]),
    ("search_security_events", &[ProductKey::SecurityEvents]),
    ("security_event_summary", &[ProductKey::SecurityEvents]),
    ("query_security_cases", &[ProductKey::SecurityEvents]),
    ("lookup_threat_intel", &[ProductKey::SecurityEvents]),
    ("security_entity_activity", &[ProductKey::SecurityEvents]),
    ("query_security_playbooks", &[ProductKey::SecurityEvents]),
    ("add_security_case_note", &[ProductKey::SecurityEvents]),
    ("run_security_playbook", &[ProductKey::SecurityEvents]),
    ("query_data_stores", &[ProductKey::DataSecurity]),
    ("query_data_security_issues", &[ProductKey::DataSecurity]),
    ("query_data_store_access", &[ProductKey::DataSecurity]),
    ("scrub_data_security_finding", &[ProductKey::DataSecurity]),
    ("judge_data_security_finding", &[ProductKey::DataSecurity]),
    ("change_data_security_issue", &[ProductKey::DataSecurity]),
    ("set_data_store_owners", &[ProductKey::DataSecurity]),
    ("draft_data_security_rule", &[ProductKey::DataSecurity]),
    ("save_data_security_rule", &[ProductKey::DataSecurity]),
    ("respond_on_data_store", &[ProductKey::DataSecurity]),
    ("query_data_security_proposals", &[ProductKey::DataSecurity]),
    ("decide_data_security_proposal", &[ProductKey::DataSecurity]),
    (
        "fix_data_security_issue_with_ai",
        &[ProductKey::DataSecurity, ProductKey::Code],
    ),
    ("query_ai_insights", &[ProductKey::AIInsights]),
    ("list_code_repositories", &[ProductKey::Code]),
    ("find_code_for_exception", &[ProductKey::Code]),
    ("search_code", &[ProductKey::Code]),
    ("read_code_file", &[ProductKey::Code]),
    ("open_code_pull_request", &[ProductKey::Code]),
    ("commit_code_to_branch", &[ProductKey::Code]),
    ("query_rum_applications", &[ProductKey::Rum]),
    ("query_rum_web_vitals", &[ProductKey::Rum]),
    ("query_network_transceivers", &[ProductKey::Network]),
    ("query_cloud_resource", &[ProductKey::Cloud]),
    ("query_cloud_accounts", &[ProductKey::Cloud]),
    ("query_workflows", &[ProductKey::Workflows]),
    ("find_workflow_components", &[ProductKey::Workflows]),
    ("check_workflow_draft", &[ProductKey::Workflows]),
    ("create_workflow", &[ProductKey::Workflows]),
    ("update_workflow", &[ProductKey::Workflows]),
    ("query_runbooks", &[ProductKey::Runbooks]),
    ("run_runbook", &[ProductKey::Runbooks]),
];

/// The products a tool reads or changes (`getToolProducts`).
fn tool_products(tool_name: &str) -> &'static [ProductKey] {
    TOOL_PRODUCTS
        .iter()
        .find(|(name, _)| *name == tool_name)
        .map_or(&[], |(_, products)| products)
}

/// What one answer drew on, each once, in the order its tools ran (`getAskAiAnswerSources`):
/// the products of its tools, `docs` for OneUptime's documentation, `other_data` for a tool of
/// no product, and `nothing` for an answer that ran no tool.
pub fn answer_sources<'a>(tool_names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut sources: Vec<String> = Vec::new();
    let mut add = |source: &str| {
        if !sources.iter().any(|known| known == source) {
            sources.push(source.to_string());
        }
    };
    for tool_name in tool_names {
        if tool_name.is_empty() {
            continue;
        }
        if ASK_AI_DOCS_TOOLS.contains(&tool_name) {
            add(SOURCE_DOCS);
            continue;
        }
        let products = tool_products(tool_name);
        if products.is_empty() {
            add(SOURCE_OTHER_DATA);
            continue;
        }
        for product in products {
            add(product.as_str());
        }
    }
    if sources.is_empty() {
        sources.push(SOURCE_NOTHING.to_string());
    }
    sources
}

/// Where a source is listed among those as many answers drew on: the products in their
/// order, then `docs`, `other_data` and `nothing`.
fn source_rank(source: &str) -> usize {
    ProductKey::ALL
        .iter()
        .position(|product| product.as_str() == source)
        .or_else(|| {
            [SOURCE_DOCS, SOURCE_OTHER_DATA, SOURCE_NOTHING]
                .iter()
                .position(|known| *known == source)
                .map(|index| ProductKey::ALL.len() + index)
        })
        .unwrap_or(usize::MAX)
}

/// How many answers drew on each source, most first (`countAskAiSources`).
pub fn count_sources(answers: &[Vec<String>]) -> Vec<(String, u64)> {
    let mut counts: HashMap<String, u64> = HashMap::new();
    for sources in answers {
        let mut seen: Vec<&String> = Vec::new();
        for source in sources {
            if seen.contains(&source) {
                continue;
            }
            seen.push(source);
            *counts.entry(source.clone()).or_default() += 1;
        }
    }
    let mut counted: Vec<(String, u64)> = counts.into_iter().collect();
    counted.sort_by(|(a, a_count), (b, b_count)| {
        b_count
            .cmp(a_count)
            .then_with(|| source_rank(a).cmp(&source_rank(b)))
    });
    counted
}

/// How a project's Ask AI answers were rated since `since` (`getProjectAskAiRatings`), read
/// as the server: the thumbs, and the names of the tools each answer rated down ran.
pub async fn read_project_ratings(
    pool: &PgPool,
    project_id: uuid::Uuid,
    since: DateTime<Utc>,
) -> Result<Value, AiError> {
    let internal = |error: sqlx::Error| AiError::Internal(error.to_string());
    let count = |feedback: &'static str| {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "AIConversationMessage"
               WHERE "projectId" = $1 AND "userFeedback" = $2 AND "updatedAt" >= $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(feedback)
        .bind(since)
        .fetch_one(pool)
    };
    let helpful = count("Up").await.map_err(internal)?;
    let not_helpful = count("Down").await.map_err(internal)?;
    let rated_down: Vec<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "citations" FROM "AIConversationMessage"
           WHERE "projectId" = $1 AND "userFeedback" = 'Down' AND "updatedAt" >= $2
             AND "deletedAt" IS NULL
           ORDER BY "updatedAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(since)
    .bind(ASK_AI_RATED_DOWN_SCAN_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(internal)?;
    let answers: Vec<Vec<String>> = rated_down
        .iter()
        .map(|citations| {
            let citations = citations
                .as_ref()
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            answer_sources(citations.iter().map(|citation| {
                citation
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            }))
        })
        .collect();
    let drew_on: Vec<Value> = count_sources(&answers)
        .into_iter()
        .map(|(source, answers)| json!({ "source": source, "answers": answers }))
        .collect();
    Ok(json!({
        "sinceDays": ASK_AI_RATINGS_DAYS,
        "helpful": helpful,
        "notHelpful": not_helpful,
        "ratedDownDrewOn": drew_on,
    }))
}

/// The ratings route's state: who is calling, and the database the ratings are read from.
#[derive(Debug, Clone)]
pub struct AskAiRatingsState {
    ai: Arc<AiState>,
    pool: PgPool,
}

impl AskAiRatingsState {
    /// Callers resolved as the AI routes resolve them; ratings read from `pool`.
    pub fn new(ai: Arc<AiState>, pool: PgPool) -> Self {
        Self { ai, pool }
    }
}

/// `GET /ai-chat/ratings`.
async fn ratings(
    State(state): State<Arc<AskAiRatingsState>>,
    headers: HeaderMap,
) -> Result<Response, ApprovalError> {
    let caller = authenticate_user(&state.ai, &headers, None)
        .await?
        .ok_or_else(|| AiError::Unauthorized(AUTHENTICATION_REQUIRED_MESSAGE.to_string()))?;
    let now = Utc::now();
    // `assertAuthenticatedProjectMember`: a signed-in person of the project the request names.
    let tenant = caller
        .normalized_tenant_id()
        .ok_or_else(|| ApprovalError::bad_data(PROJECT_ID_REQUIRED_MESSAGE))?;
    let user_id = caller
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|user_id| !user_id.is_empty());
    let (Some(user_id), Some(_)) = (user_id, caller.tenant_access(&tenant)) else {
        return Err(ApprovalError::not_authorized(NOT_A_PROJECT_MEMBER_MESSAGE));
    };
    let member = ApprovalContext::new(&tenant, user_id, &caller, now);
    if !member.holds_any(&ASK_AI_RATINGS_PERMISSIONS) {
        return Err(ApprovalError::not_authorized(
            ASK_AI_RATINGS_REFUSED_MESSAGE,
        ));
    }
    let project_id = uuid::Uuid::parse_str(&member.project_id)
        .map_err(|_| ApprovalError::bad_data(PROJECT_ID_REQUIRED_MESSAGE))?;
    let since = now - Duration::days(ASK_AI_RATINGS_DAYS);
    let body = read_project_ratings(&state.pool, project_id, since).await?;
    let mut response = Json(body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    Ok(response)
}

/// The ratings route, under `/api`.
pub fn build_ask_ai_ratings_router(state: Arc<AskAiRatingsState>) -> Router {
    Router::new().nest(
        "/api",
        Router::new()
            .route(ASK_AI_RATINGS_PATH, get(ratings))
            .with_state(state),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_draws_on_its_tools_products_once_each() {
        assert_eq!(
            answer_sources([
                "query_incidents",
                "search_incidents",
                "search_docs",
                "lookup_context"
            ]),
            vec!["incidents", "docs", "other_data"]
        );
        assert_eq!(answer_sources(["", ""]), vec!["nothing"]);
        assert_eq!(
            answer_sources(["set_up_service_monitor"]),
            vec!["monitors", "services"]
        );
    }

    #[test]
    fn sources_are_counted_most_first_then_in_product_order() {
        let answers = vec![
            vec!["docs".to_string()],
            vec!["incidents".to_string(), "docs".to_string()],
            vec!["monitors".to_string()],
            vec!["incidents".to_string()],
        ];
        assert_eq!(
            count_sources(&answers),
            vec![
                ("incidents".to_string(), 2),
                ("docs".to_string(), 2),
                ("monitors".to_string(), 1),
            ]
        );
    }
}
