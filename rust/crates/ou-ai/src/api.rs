//! The AI routes the dashboard reads on PostgreSQL, answered as Node's answer them:
//!
//! - `POST /ai/daily-usage` (`AIDailyUsageAPI`): what the project's AI used today, against
//!   its own daily limits - Settings → AI.
//! - `POST /ai/recharge` and `GET /ai/auto-recharge-state` (`AIBillingAPI`): AI credits.
//! - `POST /llm-provider/global-llms` (`LlmProviderAPI`): the providers every project may use.
//! - `POST /ai-chat/providers` (`AIChatAPI`): the providers a member can choose from, and
//!   whether AI is on for the project.
//! - `/ai-investigation-rule`, under it too and by any method (`RetiredApiRoute`): 410 Gone,
//!   naming the AI rules that replaced investigation rules.
//!
//! The caller is the one ou-base-api resolves from the request's credentials
//! ([`resolve_caller`]), as Node's `UserMiddleware` and `CommonAPI` resolve it; a refusal is
//! answered by whoever refuses it in Node (`message` from a middleware or
//! `Response.sendErrorResponse`, `error` from the express error handler).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use chrono::Utc;
use ou_base_api::router::{middleware_error_answer, route_error_answer};
use ou_base_api::{resolve_caller, AuthRefusal, AuthRequestInput, AuthResolver, RefusedBy};
use ou_db_pg::table_permission::{assert_can_operate_on_table, ModelPermissions};
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, UserType};
use ou_wire::{is_valid_request_id, ListData, WireErrorResponse, HEADER_REQUEST_ID};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::billing::{AiBilling, AutoRechargeState, BILLING_NOT_ENABLED_MESSAGE};
use crate::daily_limits::to_iso_string;
use crate::provider_test::READ_ONLY_CREDENTIAL_MESSAGE;
use crate::store::{provider_for_project, selectable_providers, LlmProviderStore, ProjectAiStore};
use crate::usage::AiUsage;

/// A request made by no one, to a route that needs someone
/// (`DatabaseCommonInteractionPropsUtil.AUTHENTICATION_REQUIRED_MESSAGE`).
pub const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// A request for a project's records without a project (`CommonAPI`).
pub const PROJECT_ID_REQUIRED_MESSAGE: &str = "Project ID is required";

/// A caller outside the project (`CommonAPI.assertAuthenticatedProjectPrincipal`).
pub const NOT_AUTHORIZED_FOR_PROJECT_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// A caller who may not read the project's AI Logs, asking for its AI usage.
pub const AI_USAGE_NOT_PERMITTED_MESSAGE: &str =
    "You do not have permission to read this project's AI usage.";

/// A caller who may not read the project's LLM providers.
pub const LLM_PROVIDERS_NOT_PERMITTED_MESSAGE: &str =
    "You do not have permission to read this project's LLM providers.";

/// Who may recharge the AI credits (`AI_RECHARGE_PERMISSIONS`).
pub const AI_RECHARGE_PERMISSIONS: [&str; 2] = ["ProjectOwner", "ManageProjectBilling"];

/// `LlmLog`'s read permissions (`Models/DatabaseModels/LlmLog.ts`).
pub const LLM_LOG: ModelPermissions = ModelPermissions {
    table_name: "LlmLog",
    singular_name: "LLM Log",
    records: "LLM logs",
    is_operational_resource: false,
    has_labels: false,
    create: &[],
    read: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("ReadLlmLog", "Read LLM Log"),
    ],
    update: &[],
    delete: &[],
};

/// Who reads a project's LLM providers (`LlmProvider`'s `PROVIDER_READERS`).
pub const LLM_PROVIDER_READERS: [&str; 8] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "ReadProjectLlm",
];

/// What the AI routes read and write.
#[derive(Clone)]
pub struct AiApiState {
    resolver: Arc<dyn AuthResolver>,
    projects: Arc<dyn ProjectAiStore>,
    providers: Arc<dyn LlmProviderStore>,
    usage: AiUsage,
    billing: AiBilling,
}

impl AiApiState {
    /// The routes' state: `resolver` tells callers apart, as for every route.
    pub fn new(
        resolver: Arc<dyn AuthResolver>,
        projects: Arc<dyn ProjectAiStore>,
        providers: Arc<dyn LlmProviderStore>,
        usage: AiUsage,
        billing: AiBilling,
    ) -> Self {
        Self {
            resolver,
            projects,
            providers,
            usage,
            billing,
        }
    }
}

/// The resolver holds the secrets sessions are signed with: nothing of it is printed.
impl fmt::Debug for AiApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiApiState")
            .field("usage", &self.usage)
            .field("billing", &self.billing)
            .finish_non_exhaustive()
    }
}

/// The AI routes on `state`.
pub fn build_ai_api_router(state: Arc<AiApiState>) -> Router {
    Router::new()
        .route("/ai/daily-usage", post(daily_usage))
        .route("/ai/recharge", post(recharge))
        .route("/ai/auto-recharge-state", get(auto_recharge_state))
        .route("/llm-provider/global-llms", post(global_llms))
        .route("/ai-chat/providers", post(chat_providers))
        .route(
            RETIRED_AI_INVESTIGATION_RULE_PATH,
            any(retired_ai_investigation_rule),
        )
        .route(
            &format!("{RETIRED_AI_INVESTIGATION_RULE_PATH}/{{*rest}}"),
            any(retired_ai_investigation_rule),
        )
        .with_state(state)
}

/// The route investigation rules were served at (`RETIRED_AI_INVESTIGATION_RULE_API.path`).
pub const RETIRED_AI_INVESTIGATION_RULE_PATH: &str = "/ai-investigation-rule";

/// What a call to investigation rules' old route is told (`RETIRED_AI_INVESTIGATION_RULE_API`):
/// the whole answer an API, Terraform or MCP client written against them reads.
pub const RETIRED_AI_INVESTIGATION_RULE_MESSAGE: &str = "Investigation rules are AI rules now, and the investigation rules this project had were moved into them. Use the AI Rule resource instead: /api/auto-remediation-rule (Terraform: oneuptime_ai_rule). A rule that only investigates, as an investigation rule did, has investigates set to true and fixes set to false. See /docs/installation/upgrading.";

/// `RetiredApiRoute`'s answer, to every method: investigation rules are gone and not coming
/// back (410), and the message names what replaced them.
async fn retired_ai_investigation_rule() -> Response {
    let answer = json!({ "message": RETIRED_AI_INVESTIGATION_RULE_MESSAGE });
    (StatusCode::GONE, Json(answer)).into_response()
}

/// An answer Node's error shapes give; `Retry-After` in whole seconds, when it says one.
pub(crate) fn wire(answer: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let retry_after = answer.retry_after.as_deref().map(HeaderValue::from_str);
    let mut response = (status, Json(Value::Object(answer.body))).into_response();
    let headers = retry_after.into_iter().flatten();
    response
        .headers_mut()
        .extend(headers.map(|value| (axum::http::header::RETRY_AFTER, value)));
    response
}

/// The express error handler's answer (`next(err)`): the reason in `error`.
pub(crate) fn next_err(error: &DbError, props: &InteractionProps) -> Response {
    wire(route_error_answer(error, props.request_id.as_deref()))
}

/// `Response.sendErrorResponse`'s answer: the reason in `message`.
fn send_error_response(error: &DbError, props: &InteractionProps) -> Response {
    wire(middleware_error_answer(error, props.request_id.as_deref()))
}

/// The request's id, as the error answers quote it.
pub(crate) fn request_id_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
        .filter(|id| is_valid_request_id(id))
        .map(str::to_string)
}

/// The request's caller (`UserMiddleware.getUserMiddleware` and
/// `CommonAPI.getDatabaseCommonInteractionProps`), or the answer to its refusal.
async fn caller(
    state: &AiApiState,
    headers: HeaderMap,
    query: HashMap<String, String>,
    body: Option<Map<String, Value>>,
) -> Result<InteractionProps, Response> {
    let request_id = request_id_of(&headers);
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: query,
        headers,
        body,
    };
    resolve_caller(state.resolver.as_ref(), &input)
        .await
        .map_err(|AuthRefusal { error, refused_by }| {
            wire(match refused_by {
                RefusedBy::Middleware => middleware_error_answer(&error, request_id.as_deref()),
                RefusedBy::ErrorHandler => route_error_answer(&error, request_id.as_deref()),
            })
        })
}

/// The JSON object a request carries, if it carries one.
pub(crate) fn body_of(raw: &Bytes) -> Option<Map<String, Value>> {
    match serde_json::from_slice(raw) {
        Ok(Value::Object(body)) => Some(body),
        _ => None,
    }
}

/// `UserMiddleware.requireUserAuthentication`: a request made by no one is refused.
fn require_user_authentication(props: &InteractionProps) -> Result<(), Response> {
    if props.is_anonymous() {
        return Err(send_error_response(
            &DbError::NotAuthenticated(AUTHENTICATION_REQUIRED_MESSAGE.to_string()),
            props,
        ));
    }
    Ok(())
}

/// `CommonAPI.assertCredentialsPresent`.
fn assert_credentials_present(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// The project the caller asks about (`tenantid`), as a UUID.
fn tenant_of(props: &InteractionProps) -> Result<Uuid, DbError> {
    props
        .normalized_tenant_id()
        .and_then(|tenant| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DbError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()))
}

/// `CommonAPI.assertAuthenticatedProjectPrincipal`: a member of the project, or one of its API
/// keys.
pub(crate) fn assert_authenticated_project_principal(
    props: &InteractionProps,
) -> Result<Uuid, DbError> {
    assert_credentials_present(props)?;
    let project_id = tenant_of(props)?;
    let is_someone = props.user_id.is_some() || props.user_type == UserType::Api;
    if !is_someone || props.tenant_access(&project_id.to_string()).is_none() {
        return Err(DbError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(project_id)
}

/// `CommonAPI.assertAuthenticatedProjectMember`: a person in the project.
pub(crate) fn assert_authenticated_project_member(
    props: &InteractionProps,
) -> Result<Uuid, DbError> {
    assert_credentials_present(props)?;
    let project_id = tenant_of(props)?;
    if props.user_id.is_none() || props.tenant_access(&project_id.to_string()).is_none() {
        return Err(DbError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(project_id)
}

/// Whether the caller holds any of `permissions` in `project_id` (`CallerPermission.holdsAnyOf`):
/// an allow row for one, and no block row without labels on any of them.
pub(crate) fn holds_any_of(
    props: &InteractionProps,
    project_id: &str,
    permissions: &[&str],
) -> bool {
    let rows = props
        .tenant_access(project_id)
        .map(|access| access.permissions.as_slice())
        .unwrap_or_default();
    let names = |row: &&ou_db_pg::UserPermission| permissions.contains(&row.permission.as_str());
    let is_blocked = rows
        .iter()
        .filter(names)
        .any(|row| row.is_block_row() && !row.has_labels());
    let is_allowed = rows.iter().filter(names).any(|row| row.is_allow_row());
    is_allowed && !is_blocked
}

/// `CommonAPI.assertPermittedInProject`: a master admin, or a caller who holds one of
/// `permissions`.
fn assert_permitted_in_project(
    props: &InteractionProps,
    project_id: Uuid,
    permissions: &[&str],
    message: &str,
) -> Result<(), DbError> {
    if props.is_master_admin || holds_any_of(props, &project_id.to_string(), permissions) {
        return Ok(());
    }
    Err(DbError::NotAuthorized(message.to_string()))
}

/// `POST /ai/daily-usage`. The figures are sums of the project's AI Logs read by no filter, as
/// Node sums them (`getProjectUsageByModelSince`), so who may ask is held to LlmLog's read
/// list instead.
async fn daily_usage(
    State(state): State<Arc<AiApiState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    raw: Bytes,
) -> Response {
    let props = match caller(&state, headers, query, body_of(&raw)).await {
        Ok(props) => props,
        Err(refused) => return refused,
    };
    let answered = async {
        let project_id = assert_authenticated_project_principal(&props)?;
        assert_can_operate_on_table(
            &LLM_LOG,
            &props,
            DatabaseRequestType::Read,
            AI_USAGE_NOT_PERMITTED_MESSAGE,
        )?;
        state
            .usage
            .project_daily_usage(project_id, Utc::now())
            .await
    };
    match answered.await {
        Ok(today) => Json(json!({
            "usedTokensToday": today.usage.used_tokens_today,
            "spentTodayInUSDCents": state
                .usage
                .is_billing_enabled()
                .then_some(today.usage.spent_today_in_usd_cents),
            "tokenLimit": today.limits.token_limit,
            "spendLimitInUSD": today.limits.spend_limit_in_usd,
            "reachedLimit": today.reached_limit,
            "dayStartedAt": to_iso_string(today.day_started_at),
            "resetsAt": to_iso_string(today.resets_at),
        }))
        .into_response(),
        Err(error) => next_err(&error, &props),
    }
}

/// An amount the recharge dialog sent (`JSONFunctions.deserializeValue`, then `parseInt` of
/// text): a number, a `PositiveNumber`, or text that starts with digits.
fn amount_of(value: Option<&Value>) -> Option<f64> {
    let parse_int = |text: &str| {
        let text = text.trim_start();
        let digits: String = text
            .char_indices()
            .take_while(|&(at, c)| c.is_ascii_digit() || (at == 0 && (c == '-' || c == '+')))
            .map(|(_, c)| c)
            .collect();
        digits.parse::<f64>().ok()
    };
    let amount = match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => parse_int(text),
        Value::Object(object) if object.get("_type") == Some(&json!("PositiveNumber")) => {
            match object.get("value")? {
                Value::Number(number) => number.as_f64(),
                Value::String(text) => text.trim().parse::<f64>().ok(),
                _ => None,
            }
        }
        _ => None,
    }?;
    // `!amount`: zero and NaN are no amount.
    (amount != 0.0 && amount.is_finite()).then_some(amount)
}

/// The project the recharge dialog names (`JSONFunctions.deserializeValue`): an id, or an
/// `ObjectID`.
fn project_of(value: Option<&Value>) -> Option<String> {
    let id = match value? {
        Value::String(id) => id.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(true) => "true".to_string(),
        Value::Object(object) if object.get("_type") == Some(&json!("ObjectID")) => {
            object.get("value")?.as_str()?.to_string()
        }
        _ => return None,
    };
    (!id.is_empty() && id != "0").then_some(id)
}

/// `POST /ai/recharge`.
async fn recharge(
    State(state): State<Arc<AiApiState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    raw: Bytes,
) -> Response {
    let body = body_of(&raw);
    let props = match caller(&state, headers, query, body.clone()).await {
        Ok(props) => props,
        Err(refused) => return refused,
    };
    if let Err(refused) = require_user_authentication(&props) {
        return refused;
    }
    if props.is_read_only_credential {
        return send_error_response(
            &DbError::Forbidden(READ_ONLY_CREDENTIAL_MESSAGE.to_string()),
            &props,
        );
    }
    let refuse =
        |message: &str| send_error_response(&DbError::BadData(message.to_string()), &props);
    if !state.billing.is_billing_enabled() {
        return refuse(BILLING_NOT_ENABLED_MESSAGE);
    }
    let body = body.unwrap_or_default();
    let Some(amount) = amount_of(body.get("amount")) else {
        return refuse("Invalid amount");
    };
    if amount > 1000.0 {
        return refuse("Amount cannot be greater than 1000");
    }
    if amount < 20.0 {
        return refuse("Amount cannot be less than 20");
    }
    let Some(project_id) = project_of(body.get("projectId")) else {
        return refuse("Invalid projectId");
    };
    // A member's projects are keyed by their ids, so a project they are in is named by one.
    let project_id = match (
        props.tenant_access(&project_id).is_some(),
        Uuid::parse_str(&project_id),
    ) {
        (true, Ok(project_id)) => project_id,
        _ => return refuse("Permission for this user not found"),
    };
    if !holds_any_of(&props, &project_id.to_string(), &AI_RECHARGE_PERMISSIONS) {
        return refuse("User does not have permission to recharge. You need any one of these permissions - ProjectOwner, CanManageProjectBilling");
    }
    match state.billing.recharge_balance(project_id, amount).await {
        Ok(_) => Json(json!({})).into_response(),
        Err(error) => next_err(&error, &props),
    }
}

/// `GET /ai/auto-recharge-state` (`AutoRechargeStateRequest.getState`).
async fn auto_recharge_state(
    State(state): State<Arc<AiApiState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let props = match caller(&state, headers, query, None).await {
        Ok(props) => props,
        Err(refused) => return refused,
    };
    if let Err(refused) = require_user_authentication(&props) {
        return refused;
    }
    let answered = async {
        let project_id = tenant_of(&props)?;
        let is_member = props
            .tenant_access(&project_id.to_string())
            .is_some_and(|access| !access.is_sso_sign_in_awaited);
        if !is_member && !props.is_master_admin {
            return Err(DbError::BadData(
                "You do not have access to this project".to_string(),
            ));
        }
        if !state.billing.is_billing_enabled() {
            return Ok(AutoRechargeState::Off);
        }
        let Some(project) = state.projects.project_ai_row(project_id).await? else {
            return Err(DbError::BadData("Project not found".to_string()));
        };
        Ok(state
            .billing
            .auto_recharge_state(project_id, &project)
            .await)
    };
    match answered.await {
        Ok(auto_recharge) => Json(json!({ "state": auto_recharge })).into_response(),
        Err(error) => next_err(&error, &props),
    }
}

/// A list query's `skip` or `limit` (`parseInt`), or `default`.
fn page_number(query: &HashMap<String, String>, name: &str, default: u64) -> u64 {
    query
        .get(name)
        .map(|value| {
            value
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
        })
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(default)
}

/// `POST /llm-provider/global-llms`: every global provider's name, description and cost, for
/// Settings → AI.
async fn global_llms(
    State(state): State<Arc<AiApiState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    raw: Bytes,
) -> Response {
    let props = match caller(&state, headers, query.clone(), body_of(&raw)).await {
        Ok(props) => props,
        Err(refused) => return refused,
    };
    if let Err(refused) = require_user_authentication(&props) {
        return refused;
    }
    match state.providers.global_providers().await {
        Ok(providers) => {
            let data: Vec<Value> = providers
                .iter()
                .map(|provider| {
                    json!({
                        "_id": provider.id.to_string(),
                        "name": provider.name,
                        "description": provider.description,
                        "costPerMillionTokensInUSDCents":
                            provider.cost_per_million_tokens_in_usd_cents,
                    })
                })
                .collect();
            let count = data.len() as u64;
            let limit = u32::try_from(page_number(&query, "limit", 10)).unwrap_or(u32::MAX);
            Json(ListData::new(
                data,
                count,
                page_number(&query, "skip", 0),
                limit,
            ))
            .into_response()
        }
        Err(error) => next_err(&error, &props),
    }
}

/// `POST /ai-chat/providers`: the providers a member can choose from in the project, its
/// default, and whether AI is on for it.
async fn chat_providers(
    State(state): State<Arc<AiApiState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    raw: Bytes,
) -> Response {
    let props = match caller(&state, headers, query, body_of(&raw)).await {
        Ok(props) => props,
        Err(refused) => return refused,
    };
    let answered = async {
        let project_id = assert_authenticated_project_member(&props)?;
        assert_permitted_in_project(
            &props,
            project_id,
            &LLM_PROVIDER_READERS,
            LLM_PROVIDERS_NOT_PERMITTED_MESSAGE,
        )?;
        tokio::try_join!(
            selectable_providers(state.providers.as_ref(), project_id),
            provider_for_project(state.providers.as_ref(), project_id),
            state.projects.project_ai_row(project_id),
        )
    };
    match answered.await {
        Ok((providers, default_provider, project)) => Json(json!({
            "isAIEnabledForProject": project.is_some_and(|project| project.enable_ai),
            "defaultProviderId": default_provider.map(|provider| provider.id.to_string()),
            "providers": providers
                .iter()
                .map(|provider| json!({
                    "id": provider.id.to_string(),
                    "name": provider.name,
                    "description": provider.description.as_deref().filter(|d| !d.is_empty()),
                    "llmType": provider.llm_type.as_deref().filter(|t| !t.is_empty()),
                    "modelName": provider.model_name.as_deref().filter(|m| !m.is_empty()),
                    "isDefault": provider.is_default,
                    "isGlobal": provider.is_global_llm,
                }))
                .collect::<Vec<Value>>(),
        }))
        .into_response(),
        Err(error) => next_err(&error, &props),
    }
}
