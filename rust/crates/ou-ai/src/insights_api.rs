//! AI Insights and AI connection routes served beside the AI pipelines
//! ([`crate::pipelines::build_app_pipelines_router`]), answered as Node's answer them:
//!
//! - `POST /ai-insight/highlights` (`AIInsightAPI`, `InsightHighlights`): what the AI Insights
//!   inbox leads with - the open finding to look at first, the service behind the most open
//!   findings, and what is new this week - read under the caller's own permissions.
//! - `POST /ai-insight/deploy-regression-revert` (`AIInsightAPI`, `DeployRegressionResponder`):
//!   human-triggered one-click Git revert pull request creation for a `DeployRegression` insight,
//!   enforcing user read access on the insight, repository read/edit access, `CodeTaskGate`,
//!   hidden-task privacy, and idempotent dedupe.
//! - `POST /llm-observability-connection/test` (`LlmObservabilityConnectionAPI`): a test of an
//!   OpenAI or Anthropic organization's admin key, an Azure subscription's app registration, a
//!   Google Cloud project's service account, an AWS access key or a Cursor team's Admin API key
//!   reads its last days of usage, and one of a Claude Enterprise compliance access key or a
//!   Microsoft 365 tenant's app registration counts its last days of conversations
//!   ([`crate::llm_connections`]).
//! - `POST /llm-observability-connection/{id}/read-now`: a read of the connection is queued now
//!   ([`crate::llm_connections::read`]), after the caller is checked as Node checks them.
//!
//! Both refuse while LLM Observability is switched off on the server
//! (`ServerProductRoutes.refuseWhileOff(ProductKey.Llm)`).
//!
//! [`find_accessible_insight`] is the access check every insight action shares
//! (`AIInsightAPI.findAccessibleInsight`).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, UserType};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::daily_limits::to_iso_string;
use crate::investigation_card::AiRunRefusal;
use crate::llm_connections::test_results::{from_error, TestFailure};
use crate::llm_connections::{
    changed_settings, test_connection, validate_settings, Settings, TestedProvider,
};
use crate::pipelines::{
    authenticate_user, authorize_resource_project, holds_any_permission, opt_str,
    require_authorized_project_id, AiState, PipelineAccess,
};
use crate::report_text::report_summary;
use crate::store::{AiInsightHighlightRow, AiInsightRecord};
use crate::AiError;

/// The most insights the highlights read (`AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT`).
pub const AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT: u32 = 500;

/// How recent a first sighting is "new" (`AI_INSIGHT_HIGHLIGHTS_NEW_WINDOW_IN_DAYS`).
pub const AI_INSIGHT_HIGHLIGHTS_NEW_WINDOW_IN_DAYS: i64 = 7;

/// The fewest open findings a service is named for (`AI_INSIGHT_HIGHLIGHTS_SERVICE_MIN`).
pub const AI_INSIGHT_HIGHLIGHTS_SERVICE_MIN: usize = 2;

/// An insight that does not exist or is not the caller's
/// (`AiRunRefusalCode.InsightNotFoundOrNoAccess`).
pub const INSIGHT_NOT_FOUND_OR_NO_ACCESS: AiRunRefusal = AiRunRefusal {
    code: "insight_not_found_or_no_access",
    message: "AI insight not found (or you do not have access to it).",
};

/// Resolving a Resolved insight (`AiRunRefusalCode.InsightAlreadyResolved`).
pub const INSIGHT_ALREADY_RESOLVED: AiRunRefusal = AiRunRefusal {
    code: "insight_already_resolved",
    message: "This AI insight is already resolved and cannot be resolved again.",
};

/// Resolving a Dismissed insight (`AiRunRefusalCode.InsightAlreadyDismissed`).
pub const INSIGHT_ALREADY_DISMISSED: AiRunRefusal = AiRunRefusal {
    code: "insight_already_dismissed",
    message: "This AI insight is already dismissed and cannot be resolved again.",
};

/// A verdict other than the two the inbox records.
pub const INVALID_VERDICT_MESSAGE: &str = "verdict must be \"Confirmed\" or \"Dismissed\".";

/// Who may test and read AI connections (`LlmObservabilityConnectionAPI.assertCanOperate`).
pub const LLM_CONNECTION_OPERATE_FORBIDDEN_MESSAGE: &str =
    "Project Owners, Project Admins and LLM Observability Admins can test and read AI connections.";

/// A read-now for something that is not a connection id.
pub const LLM_CONNECTION_INVALID_ID_MESSAGE: &str = "A valid connection ID is required.";

/// A test of no provider OneUptime connects to (`getDefinitionOrThrow`).
pub const LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE: &str =
    "Provider must be one of the AI providers and AI tools OneUptime can connect to.";

/// A read-now of a connection that is turned off (`LlmObservabilityConnectionAPI`).
pub const LLM_CONNECTION_TURNED_OFF_MESSAGE: &str =
    "This connection is turned off. Turn it on to read it.";

/// A request made by someone other than a signed-in user (`CommonAPI.assertAuthenticatedUser`).
const NOT_A_USER_MESSAGE: &str = "A logged-in user session is required.";

/// A request for a project's data from outside it (`CommonAPI.assertAuthenticatedProjectMember`).
const NOT_A_PROJECT_MEMBER_MESSAGE: &str = "You are not authorized to access this project's data.";

/// The permissions that may test and read AI connections: the model's update permissions.
const LLM_CONNECTION_OPERATE_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "LlmObservabilityAdmin"];

/// The title an AI connection's provider goes by (`LlmConnectionCatalog`).
pub fn llm_connection_provider_title(provider: &str) -> Option<&'static str> {
    Some(match provider.trim().to_ascii_lowercase().as_str() {
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "azure-openai" => "Azure OpenAI and Microsoft Foundry",
        "aws-bedrock" => "Amazon Bedrock",
        "google-vertex-ai" => "Google Vertex AI",
        "cursor" => "Cursor",
        "claude-enterprise" => "Claude Enterprise",
        "microsoft-365-copilot" => "Microsoft 365 Copilot",
        _ => return None,
    })
}

// ============================================================================
// Insight access
// ============================================================================

/// `AIInsightAPI.findAccessibleInsight`: the insight a request names, when the caller may act
/// on it. An insight that does not exist and one in another project are refused alike (`400`,
/// [`INSIGHT_NOT_FOUND_OR_NO_ACCESS`]) so the route never says whether an id exists
/// elsewhere; a caller without the project's AI write access is refused as the pipelines refuse
/// one.
pub(crate) async fn find_accessible_insight(
    state: &AiState,
    caller: Option<&InteractionProps>,
    body: &Map<String, Value>,
) -> Result<AiInsightRecord, AiError> {
    let insight_id = opt_str(body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required".to_string()))?;
    let not_found = || AiError::Refused(INSIGHT_NOT_FOUND_OR_NO_ACCESS);
    let insight = if Uuid::parse_str(insight_id).is_ok() || caller.is_none() {
        state.pipeline_store.get_insight(insight_id).await?
    } else {
        None
    };
    let access = crate::pipelines::member_or(state, caller, PipelineAccess::Write);
    let Some(insight) = insight else {
        if caller.is_some() {
            require_authorized_project_id(body, caller, access)?;
        }
        return Err(not_found());
    };
    if let Some(props) = caller {
        let caller_project = opt_str(body, "projectId")
            .map(ToString::to_string)
            .or_else(|| props.normalized_tenant_id());
        if caller_project.is_some_and(|project| !project.eq_ignore_ascii_case(&insight.project_id))
        {
            return Err(not_found());
        }
    }
    authorize_resource_project(Some(body), caller, &insight.project_id, access)?;
    // Under the person's own permissions, as Node's `findAccessibleInsight` reads it
    // (`AIInsightService.findOneById` with their props): labels and blocks hold.
    if let Some(viewer) = crate::viewer::Viewer::of(state, caller, &insight.project_id) {
        let id = Uuid::parse_str(&insight.id).map_err(|_| not_found())?;
        if !viewer.reads("AIInsight", id).await? {
            return Err(not_found());
        }
    }
    Ok(insight)
}

// ============================================================================
// Highlights
// ============================================================================

/// `POST /ai-insight/highlights` (`AIInsightAPI`): what the AI Insights inbox leads with, from
/// the findings in front of people that the caller may read. Body: `{}`. Response:
/// `AIInsightHighlights`.
pub(crate) async fn ai_insight_highlights(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    body: Option<Json<Map<String, Value>>>,
) -> Result<Json<Value>, AiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    if caller.as_ref().is_some_and(|props| props.user_id.is_none()) {
        return Err(AiError::NotAuthorized(NOT_A_USER_MESSAGE.to_string()));
    }
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Read)?;
    let rows = state
        .pipeline_store
        .list_asking_insights(
            &project_id,
            caller.as_ref(),
            AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT,
        )
        .await?;
    let is_partial = rows.len() >= AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT as usize;
    Ok(Json(build_insight_highlights(
        Utc::now(),
        &rows,
        is_partial,
    )))
}

/// High before Medium before Low; a severity a newer server added, last.
fn severity_rank(severity: &str) -> u8 {
    match severity {
        "High" => 0,
        "Medium" => 1,
        "Low" => 2,
        _ => 3,
    }
}

fn time_of(at: Option<DateTime<Utc>>) -> i64 {
    at.map_or(0, |at| at.timestamp_millis())
}

/// `InsightHighlightsBuilder.rankRows` (no row carries an impact score: the highlights never
/// read one): the most severe first, then the most recently seen, then the one seen most often.
fn rank_order(a: &AiInsightHighlightRow, b: &AiInsightHighlightRow) -> Ordering {
    severity_rank(&a.severity)
        .cmp(&severity_rank(&b.severity))
        .then_with(|| time_of(b.last_seen_at).cmp(&time_of(a.last_seen_at)))
        .then_with(|| {
            b.occurrence_count
                .unwrap_or(0)
                .cmp(&a.occurrence_count.unwrap_or(0))
        })
        .then_with(|| a.id.cmp(&b.id))
}

/// `InsightHighlightsBuilder.toFinding`: a finding as the highlights name it.
fn to_finding(row: &AiInsightHighlightRow) -> Value {
    let mut finding = Map::new();
    finding.insert("id".to_string(), json!(row.id));
    finding.insert("title".to_string(), json!(row.title));
    finding.insert("insightType".to_string(), json!(row.insight_type));
    finding.insert("severity".to_string(), json!(row.severity));
    if let Some(name) = row.service_name.as_deref().filter(|name| !name.is_empty()) {
        finding.insert("serviceName".to_string(), json!(name));
    }
    if let Some(count) = row.occurrence_count {
        finding.insert("occurrenceCount".to_string(), json!(count));
    }
    if let Some(at) = row.first_seen_at {
        finding.insert("firstSeenAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(at) = row.last_seen_at {
        finding.insert("lastSeenAt".to_string(), json!(to_iso_string(at)));
    }
    if let Some(summary) = row
        .triage_summary_markdown
        .as_deref()
        .and_then(report_summary)
    {
        finding.insert("triageSummary".to_string(), json!(summary));
    }
    Value::Object(finding)
}

/// `InsightHighlightsBuilder.getTopService`: the service behind the most open findings - at
/// least [`AI_INSIGHT_HIGHLIGHTS_SERVICE_MIN`] of them, more than any other service, and not
/// every open finding there is (that would only say the project has one service). It is a host, a
/// cluster or another resource where the findings are about that, and is counted apart from a
/// service that is called the same.
fn top_service(rows: &[AiInsightHighlightRow]) -> Option<Value> {
    struct Service {
        id: Option<String>,
        name: String,
        count: usize,
    }
    let mut order: Vec<String> = Vec::new();
    let mut services: HashMap<String, Service> = HashMap::new();
    for row in rows {
        let name = row.service_name.as_deref().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let id = row.telemetry_service_id.as_ref();
        let key = id
            .or(row.resource_id.as_ref())
            .cloned()
            .unwrap_or_else(|| format!("name:{}", name.to_lowercase()));
        let service = services.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            Service {
                id: row.telemetry_service_id.clone(),
                name: name.to_string(),
                count: 0,
            }
        });
        service.count += 1;
    }
    let mut ranked: Vec<&Service> = order.iter().filter_map(|key| services.get(key)).collect();
    ranked.sort_by(|a, b| {
        b.count.cmp(&a.count).then_with(|| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        })
    });
    let top = ranked.first()?;
    if top.count < AI_INSIGHT_HIGHLIGHTS_SERVICE_MIN
        || ranked
            .get(1)
            .is_some_and(|second| second.count >= top.count)
        || top.count >= rows.len()
    {
        return None;
    }
    let mut service = Map::new();
    if let Some(id) = &top.id {
        service.insert("id".to_string(), json!(id));
    }
    service.insert("name".to_string(), json!(top.name));
    service.insert("count".to_string(), json!(top.count));
    Some(Value::Object(service))
}

/// `InsightHighlightsBuilder.build`: the highlights of the findings read (`rows`), as of
/// `now`. `is_partial` says the read stopped at [`AI_INSIGHT_HIGHLIGHTS_SCAN_LIMIT`].
pub fn build_insight_highlights(
    now: DateTime<Utc>,
    rows: &[AiInsightHighlightRow],
    is_partial: bool,
) -> Value {
    let new_since =
        (now - Duration::days(AI_INSIGHT_HIGHLIGHTS_NEW_WINDOW_IN_DAYS)).timestamp_millis();
    let mut new_rows: Vec<&AiInsightHighlightRow> = rows
        .iter()
        .filter(|row| time_of(row.first_seen_at) >= new_since)
        .collect();
    new_rows.sort_by(|a, b| {
        time_of(b.first_seen_at)
            .cmp(&time_of(a.first_seen_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let top = rows.iter().min_by(|a, b| rank_order(a, b));
    // The newest is said only when it is not the finding already named first.
    let newest = new_rows
        .iter()
        .find(|row| top.is_none_or(|top| top.id != row.id));

    let mut highlights = Map::new();
    highlights.insert("openCount".to_string(), json!(rows.len()));
    if let Some(top) = top {
        highlights.insert("topFinding".to_string(), to_finding(top));
    }
    if let Some(service) = top_service(rows) {
        highlights.insert("topService".to_string(), service);
    }
    highlights.insert("newCount".to_string(), json!(new_rows.len()));
    if let Some(newest) = newest {
        highlights.insert("newest".to_string(), to_finding(newest));
    }
    highlights.insert("isPartial".to_string(), json!(is_partial));
    Value::Object(highlights)
}

// ============================================================================
// Deploy regression revert
// ============================================================================

/// `POST /ai-insight/deploy-regression-revert`
/// (`AIInsightAPI` -> `DeployRegressionResponder.createRevertPullRequestForInsight`):
/// starts (or idempotently returns) a Git revert pull request task for a non-Kubernetes
/// `DeployRegression` insight.
///
/// Body: `{ insightId, codeRepositoryId? }`. Response: `{ runId, alreadyExisted }`.
pub(crate) async fn ai_insight_deploy_regression_revert(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    if let Some(products) = state.server_products() {
        products
            .assert_product_is_on(ProductKey::AIInsights)
            .await?;
    }
    let insight = find_accessible_insight(&state, caller.as_ref(), &body).await?;
    if insight.insight_type != crate::insight_scan::DEPLOY_REGRESSION {
        return Err(AiError::BadData(
            "A Git revert pull request can only be started from a deploy regression insight."
                .to_string(),
        ));
    }

    let props = caller.ok_or_else(|| AiError::Unauthorized(NOT_A_USER_MESSAGE.to_string()))?;
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|raw| Uuid::parse_str(raw.trim()).ok())
        .ok_or_else(|| AiError::NotAuthorized(NOT_A_USER_MESSAGE.to_string()))?;
    let project_id = Uuid::parse_str(&insight.project_id)
        .map_err(|_| AiError::Refused(INSIGHT_NOT_FOUND_OR_NO_ACCESS))?;
    let insight_id = Uuid::parse_str(&insight.id)
        .map_err(|_| AiError::Refused(INSIGHT_NOT_FOUND_OR_NO_ACCESS))?;

    let code_tasks = state.code_tasks().ok_or_else(|| {
        AiError::Failed("Code tasks are not configured on this server.".to_string())
    })?;
    let code_repository_id = body.get("codeRepositoryId").and_then(Value::as_str);

    let result =
        crate::insight_scan::deploy_regression_responder::create_revert_pull_request_for_insight(
            code_tasks,
            code_tasks.clickhouse(),
            &props,
            project_id,
            insight_id,
            user_id,
            code_repository_id,
        )
        .await?;

    Ok(Json(json!({
        "runId": result.ai_run_id.to_string(),
        "alreadyExisted": result.already_existed,
    })))
}

/// The project a caller may test and read AI connections in (`requireUserAuthentication`,
/// `assertAuthenticatedProjectMember`, `assertCanOperate`).
fn authorize_llm_connection_operator(
    caller: Option<&InteractionProps>,
    body: &Map<String, Value>,
) -> Result<Option<String>, AiError> {
    let Some(props) = caller else {
        return Ok(opt_str(body, "projectId").map(str::to_string));
    };
    let not_a_member = || AiError::NotAuthorized(NOT_A_PROJECT_MEMBER_MESSAGE.to_string());
    if props.user_type == UserType::Api || props.user_id.is_none() {
        return Err(not_a_member());
    }
    props.assert_credential_can_write()?;
    let project_id = match (opt_str(body, "projectId"), props.normalized_tenant_id()) {
        (Some(body_project), Some(tenant)) if !body_project.eq_ignore_ascii_case(&tenant) => {
            return Err(not_a_member());
        }
        (_, Some(tenant)) => tenant,
        (Some(body_project), None) => body_project.to_string(),
        (None, None) => return Err(AiError::BadData("Project ID is required".to_string())),
    };
    if props.is_master_admin {
        return Ok(Some(project_id));
    }
    props.assert_sso_signed_in(&project_id)?;
    if props.tenant_access(&project_id).is_none() {
        return Err(not_a_member());
    }
    if !holds_any_permission(props, &project_id, LLM_CONNECTION_OPERATE_PERMISSIONS) {
        return Err(AiError::NotAuthorized(
            LLM_CONNECTION_OPERATE_FORBIDDEN_MESSAGE.to_string(),
        ));
    }
    Ok(Some(project_id))
}

/// `ServerProductRoutes.refuseWhileOff(ProductKey.Llm)`: AI connections are neither tested nor
/// read while LLM Observability is switched off on this server.
async fn refuse_while_llm_observability_off(state: &AiState) -> Result<(), AiError> {
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Llm).await?;
    }
    Ok(())
}

/// What keeps a test from reading.
enum SettingsRefused {
    /// Settings the form could still fix: the test's answer, next to the field, not a failed
    /// request (Node's `BadDataException` from `readSettingsToTest`).
    Form { provider: String, message: String },
    /// A request that fails as a request.
    Request(AiError),
}

/// `readSettingsToTest`: a saved connection's settings with the form's unsaved values over
/// them - a credential left empty keeps the stored one - or settings never saved.
async fn read_settings_to_test(
    state: &AiState,
    caller: Option<&InteractionProps>,
    project_id: Option<&str>,
    body: &Map<String, Value>,
) -> Result<Settings, SettingsRefused> {
    let provider_text = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let form = |provider: String, message: String| SettingsRefused::Form { provider, message };
    let parse = |value: Option<&Value>, label: &str| {
        ou_security_connectors::settings::parse_json_object(value, label)
    };
    // A provider that is none of the catalog's is a setting the form can fix
    // (`getDefinitionOrThrow`).
    let untested = || {
        Err(form(
            provider_text(body.get("provider")),
            LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE.to_string(),
        ))
    };
    match body.get("connectionId") {
        None | Some(Value::Null) => {
            let provider = provider_text(body.get("provider"));
            let Some(tested) = TestedProvider::of(&provider) else {
                return untested();
            };
            let config = parse(body.get("config"), "Settings")
                .map_err(|message| form(provider.clone(), message))?;
            let secrets = parse(body.get("secrets"), "Credentials")
                .map_err(|message| form(provider.clone(), message))?;
            validate_settings(tested, config, secrets, true)
                .map_err(|message| form(provider, message))
        }
        Some(connection_id) => {
            let provider = provider_text(body.get("provider"));
            let connection_id = connection_id
                .as_str()
                .and_then(|id| Uuid::parse_str(id.trim()).ok())
                .ok_or_else(|| {
                    form(
                        provider.clone(),
                        LLM_CONNECTION_INVALID_ID_MESSAGE.to_string(),
                    )
                })?;
            let stored = read_stored_connection(state, caller, project_id, connection_id)
                .await
                .map_err(SettingsRefused::Request)?;
            let Some(tested) = TestedProvider::of(&stored.provider) else {
                return untested();
            };
            // A refusal names the provider the request named, as Node's test answer does.
            let config = match body.get("config") {
                Some(config) => Some(
                    parse(Some(config), "Settings")
                        .map_err(|message| form(provider.clone(), message))?,
                ),
                None => None,
            };
            let provided = match body.get("secrets") {
                Some(secrets) => parse(Some(secrets), "Credentials")
                    .map_err(|message| form(provider.clone(), message))?,
                None => Map::new(),
            };
            changed_settings(
                tested,
                (&stored.config, &stored.secrets),
                (config, &provided),
            )
            .map_err(|message| form(provider, message))
        }
    }
}

/// A saved connection's settings, decrypted (`getConnectorSettings`).
struct StoredConnection {
    provider: String,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
}

/// The connection `connection_id`, when the caller may read it in their project
/// (`assertResourceBelongsToProject`), with its settings read as OneUptime.
async fn read_stored_connection(
    state: &AiState,
    caller: Option<&InteractionProps>,
    project_id: Option<&str>,
    connection_id: Uuid,
) -> Result<StoredConnection, AiError> {
    let service = state
        .pipeline_store
        .pg_service()
        .ok_or_else(|| AiError::Failed("This server cannot read AI connections.".to_string()))?;
    let table = ou_db_pg::metadata::find_table("LlmObservabilityConnection").ok_or_else(|| {
        AiError::Internal("No table is named LlmObservabilityConnection.".to_string())
    })?;
    let not_theirs = || AiError::NotAuthorized(NOT_A_PROJECT_MEMBER_MESSAGE.to_string());
    let project_id = project_id.ok_or_else(not_theirs)?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(connection_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id));
    let reader = caller.cloned().unwrap_or_else(InteractionProps::root);
    let select = |columns: &[&str]| -> Map<String, Value> {
        columns
            .iter()
            .map(|column| ((*column).to_string(), json!(true)))
            .collect()
    };
    let accessible = service
        .find_by(
            table,
            query.clone(),
            Some(&select(&["_id", "projectId"])),
            None,
            0,
            1,
            &reader,
            false,
        )
        .await
        .map_err(AiError::from)?;
    if accessible.rows.is_empty() {
        return Err(not_theirs());
    }
    let stored = service
        .find_by(
            table,
            query,
            Some(&select(&["_id", "provider", "config", "secrets"])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await
        .map_err(AiError::from)?;
    let row = stored
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| AiError::BadData("The connection no longer exists.".to_string()))?;
    let parse = |value: Option<&Value>, label: &str| {
        ou_security_connectors::settings::parse_json_object(value, label).map_err(AiError::BadData)
    };
    Ok(StoredConnection {
        provider: row
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        config: parse(row.get("config"), "Settings")?,
        secrets: parse(row.get("secrets"), "Credentials")?,
    })
}

/// `POST /llm-observability-connection/test`: after the caller is checked, a small real read of
/// the connection's provider with the settings the form sent, or a saved connection's merged over
/// them ([`test_connection`]), answered as the `LlmConnectionTestResult` the Connect page reads.
/// A provider whose connector is not ported is refused (`400`), naming it. Nothing is imported or
/// stored.
pub(crate) async fn llm_observability_connection_test(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    body: Option<Json<Map<String, Value>>>,
) -> Result<Json<Value>, AiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    refuse_while_llm_observability_off(&state).await?;
    let project_id = authorize_llm_connection_operator(caller.as_ref(), &body)?;
    let settings =
        match read_settings_to_test(&state, caller.as_ref(), project_id.as_deref(), &body).await {
            Ok(settings) => settings,
            Err(SettingsRefused::Form { provider, message }) => {
                let result = from_error(&provider, &TestFailure::Settings(message), &[], 0);
                return Ok(Json(serde_json::to_value(result).unwrap_or(Value::Null)));
            }
            Err(SettingsRefused::Request(error)) => return Err(error),
        };
    let transport = state
        .llm_connector_transport()
        .ok_or_else(|| AiError::Failed("This server cannot reach AI providers.".to_string()))?;
    let result = test_connection(&settings, transport.as_ref(), Utc::now(), None).await;
    Ok(Json(serde_json::to_value(result).unwrap_or(Value::Null)))
}

/// `POST /llm-observability-connection/{id}/read-now` (`LlmObservabilityConnectionAPI`): a read
/// of the connection, queued now, when the caller may read it in their project and it is
/// turned on. Answers `{ queued: true }`.
pub(crate) async fn llm_observability_connection_read_now(
    State(state): State<Arc<AiState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    body: Option<Json<Map<String, Value>>>,
) -> Result<Json<Value>, AiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    refuse_while_llm_observability_off(&state).await?;
    let project_id = authorize_llm_connection_operator(caller.as_ref(), &body)?;
    let Ok(connection_id) = Uuid::parse_str(connection_id.trim()) else {
        return Err(AiError::BadData(
            LLM_CONNECTION_INVALID_ID_MESSAGE.to_string(),
        ));
    };
    let service = state
        .pipeline_store
        .pg_service()
        .ok_or_else(|| AiError::Failed("This server cannot read AI connections.".to_string()))?;
    let pool = state.pipeline_store.pg_pool().cloned().ok_or_else(|| {
        AiError::Failed("This server cannot queue a read of an AI connection.".to_string())
    })?;
    let table = ou_db_pg::metadata::find_table("LlmObservabilityConnection").ok_or_else(|| {
        AiError::Internal("No table is named LlmObservabilityConnection.".to_string())
    })?;
    let not_theirs = || AiError::NotAuthorized(NOT_A_PROJECT_MEMBER_MESSAGE.to_string());
    let project_id = project_id.ok_or_else(not_theirs)?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(connection_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id));
    let select: Map<String, Value> = ["_id", "projectId", "isEnabled"]
        .into_iter()
        .map(|column| (column.to_string(), json!(true)))
        .collect();
    let reader = caller.unwrap_or_else(InteractionProps::root);
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &reader, false)
        .await
        .map_err(AiError::from)?;
    let connection = found.rows.into_iter().next().ok_or_else(not_theirs)?;
    if connection.get("isEnabled").and_then(Value::as_bool) != Some(true) {
        return Err(AiError::BadData(
            LLM_CONNECTION_TURNED_OFF_MESSAGE.to_string(),
        ));
    }
    crate::llm_connections::read::enqueue_read(&pool, connection_id)
        .await
        .map_err(AiError::Internal)?;
    Ok(Json(json!({ "queued": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, severity: &str, last_seen_hours_ago: i64) -> AiInsightHighlightRow {
        let now = Utc::now();
        AiInsightHighlightRow {
            id: id.to_string(),
            title: format!("Insight {id}"),
            insight_type: "NewException".to_string(),
            severity: severity.to_string(),
            service_name: None,
            telemetry_service_id: None,
            resource_id: None,
            occurrence_count: Some(1),
            first_seen_at: Some(now - Duration::days(30)),
            last_seen_at: Some(now - Duration::hours(last_seen_hours_ago)),
            triage_summary_markdown: None,
        }
    }

    #[test]
    fn highlights_lead_with_the_most_severe_then_the_most_recent() {
        let rows = vec![
            row("a", "Low", 1),
            row("b", "High", 5),
            row("c", "High", 2),
            row("d", "Medium", 0),
        ];
        let highlights = build_insight_highlights(Utc::now(), &rows, false);
        assert_eq!(highlights["openCount"], json!(4));
        assert_eq!(highlights["topFinding"]["id"], json!("c"));
        assert_eq!(highlights["newCount"], json!(0));
        assert!(highlights.get("newest").is_none());
        assert!(highlights.get("topService").is_none());
        assert_eq!(highlights["isPartial"], json!(false));
    }

    #[test]
    fn highlights_name_a_service_only_when_it_leads_and_is_not_everything() {
        let mut rows = vec![row("a", "High", 1), row("b", "High", 2), row("c", "Low", 3)];
        rows[0].service_name = Some("checkout".to_string());
        rows[1].service_name = Some("Checkout ".to_string());
        rows[2].service_name = Some("search".to_string());
        let highlights = build_insight_highlights(Utc::now(), &rows, false);
        assert_eq!(
            highlights["topService"],
            json!({"name": "checkout", "count": 2})
        );

        // Every open finding in one service says nothing.
        let highlights = build_insight_highlights(Utc::now(), &rows[..2], false);
        assert!(highlights.get("topService").is_none());

        // A tie names no service.
        rows[2].service_name = Some("search".to_string());
        let mut tied = rows.clone();
        tied.push(row("d", "Low", 4));
        tied[3].service_name = Some("search".to_string());
        let highlights = build_insight_highlights(Utc::now(), &tied, false);
        assert!(highlights.get("topService").is_none());
    }

    #[test]
    fn highlights_count_a_cluster_apart_from_a_service_that_is_called_the_same() {
        let mut rows = vec![row("a", "High", 1), row("b", "High", 2), row("c", "Low", 3)];
        rows[0].service_name = Some("checkout".to_string());
        rows[0].resource_id = Some("cluster".to_string());
        rows[1].service_name = Some("checkout".to_string());
        let highlights = build_insight_highlights(Utc::now(), &rows, false);
        assert!(highlights.get("topService").is_none());

        // Two findings in the cluster lead.
        rows[1].resource_id = Some("cluster".to_string());
        let highlights = build_insight_highlights(Utc::now(), &rows, false);
        assert_eq!(
            highlights["topService"],
            json!({"name": "checkout", "count": 2})
        );
    }

    #[test]
    fn highlights_say_what_is_new_besides_the_top_finding() {
        let now = Utc::now();
        let mut rows = vec![row("a", "High", 1), row("b", "Low", 2), row("c", "Low", 3)];
        rows[0].first_seen_at = Some(now - Duration::hours(1));
        rows[1].first_seen_at = Some(now - Duration::hours(2));
        rows[2].first_seen_at = Some(now - Duration::days(8));
        let highlights = build_insight_highlights(now, &rows, true);
        assert_eq!(highlights["newCount"], json!(2));
        assert_eq!(highlights["topFinding"]["id"], json!("a"));
        assert_eq!(highlights["newest"]["id"], json!("b"));
        assert_eq!(highlights["isPartial"], json!(true));
    }
}
