//! HTTP API router (`/workflow/*` and `/api/huntress/webhook/{secretkey}`) enforcing
//! cluster-key auth, POST-only CSRF protection, 50 MiB public webhook body caps,
//! cluster-key header stripping, all 5 webhook verification handshakes, Huntress raw-body
//! HMAC verification, BaseModel `on-create-or-update` fanout, `listen-on` filtering,
//! and private incident/alert/episode refusal.

mod member_routes;
mod step_samples;
mod webhooks_and_triggers;

pub(crate) use member_routes::record_trigger;
pub use member_routes::{refused_approvals, start_run_by_hand, RunByHandAsk};
pub use step_samples::StepSampleRun;
pub use webhooks_and_triggers::{
    recognize_webhook_handshake, WebhookHandshakeAnswer, HUNTRESS_DELIVERY_CACHE_NAMESPACE,
};

use member_routes::*;
use webhooks_and_triggers::*;

use crate::components::{
    pascal_case_to_dashes, workflow_private_record_refusal, BaseModelStore, PRIVATE_RECORD_TABLES,
};
use crate::engine::{RunByHand, WorkflowEngine, WorkflowQueue, WorkflowStore};
use crate::huntress::ParsedWebhook;
use crate::record_events::is_update_watched;
use crate::run_as::RunAsAction;
use crate::run_records::{
    as_cannot_read, resolve_run_record_values, search_run_records, NOT_A_RECORD_TRIGGER_MESSAGE,
    RUN_RECORD_SEARCH_MAX_LENGTH, SEARCH_TOO_LONG_MESSAGE,
};
use crate::template::RefreshNowRefusal;
use crate::types::{ExecuteWorkflowRequest, WorkflowDefinition, WorkflowError};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, OriginalUri, Path, RawQuery, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use ou_base_api::router::{middleware_error_answer, route_error_answer};
use ou_base_api::{resolve_user_middleware, AuthRequestInput, AuthResolver};
use ou_cache::DistributedLock;
use ou_config::js_json::{self, JsObject, JsValue};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::table_permission::{assert_can_operate_on_table, ModelPermissions};
use ou_db_pg::{
    DatabaseRequestType, DbError, HeldPermissions, InteractionProps, RbacEngine, UserType,
};
use ou_schema_ir::{
    find_pg_table, pg_tables, table_permissions, PgColumnDescriptor, PgTableDescriptor,
};
use ou_security::qs::parse_query;
use ou_security::request_body::{media_type_of, read_body, read_webhook_body};
use ou_security::{ClusterKeyAuthorization, RequestBodyLimit};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// Maximum body size on `GET|POST|OPTIONS /workflow/trigger/{secretkey}` (`50 MiB`).
pub const PUBLIC_WEBHOOK_MAX_BODY_BYTES: usize = 50 * 1024 * 1024;
/// The longest body of a Huntress event, in UTF-16 code units as Node counts the raw
/// body's length (`HUNTRESS_MAX_BODY_LENGTH`, `5 MiB`).
pub const HUNTRESS_MAX_BODY_BYTES: usize = 5 * 1024 * 1024;
/// Maximum verification challenge token length (`512` chars).
pub const MAX_VERIFICATION_TOKEN_LENGTH: usize = 512;
/// Maximum CloudEvents verification origin hostname length (`253` chars).
pub const MAX_VERIFICATION_ORIGIN_LENGTH: usize = 253;

/// Trigger IDs that require a signed webhook endpoint and are refused on the unsigned
/// `/workflow/trigger/{secretkey}` route.
pub const SIGNED_WEBHOOK_TRIGGER_IDS: &[&str] = &["huntress-incident-report"];

/// Node's Webhook trigger's refusal of a workflow whose trigger signs its requests
/// (`SIGNED_WEBHOOK_WORKFLOW_MESSAGE`, Server/Types/Workflow/Components/Webhook.ts).
const SIGNED_WEBHOOK_WORKFLOW_MESSAGE: &str = "This workflow starts from Huntress, which signs its requests. Send them to the URL its Huntress trigger shows.";

/// Why an archived workflow does not run (`WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE`,
/// Common/Types/Workflow/WorkflowArchive.ts).
const WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE: &str =
    "This workflow is archived, so it does not run. Unarchive it to run it again.";

/// Why a workflow that is off is not started by its trigger (`WORKFLOW_TURNED_OFF_MESSAGE`,
/// Common/Types/Workflow/WorkflowEnabled.ts).
const WORKFLOW_TURNED_OFF_MESSAGE: &str = "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again.";

/// The member a session token stands for, on the member routes: a stand-in for what Node's
/// `UserMiddleware` reads from a session and its permissions.
#[derive(Debug, Clone)]
pub struct AuthenticatedMember {
    /// Authenticated signed-in user ID (`None` for non-user credentials such as API keys;
    /// never populated with an API key ID).
    pub user_id: Option<String>,
    /// Authenticated API key ID, kept separate from [`Self::user_id`].
    pub api_key_id: Option<String>,
    /// The project the member belongs to: the one tenant its permissions name.
    pub project_id: String,
    /// Whether the member may run a whole workflow by hand (`WORKFLOW_RUN_PERMISSIONS`): who
    /// may change workflows does, and who has a role that only runs them.
    pub can_run_workflows: bool,
    /// Whether the member may change the project's workflows (`WORKFLOW_EDIT_PERMISSIONS`),
    /// which running one step on its own takes as well.
    pub can_edit_workflows: bool,
    /// Whether this member can read `WorkflowLog` records.
    pub can_read_logs: bool,
}

/// Where the Huntress deliveries that started a run are remembered: a [`DistributedLock`],
/// whose lease on a delivery's key is the delivery remembered.
pub trait HuntressDeliveryStore: DistributedLock + std::fmt::Debug {}

impl<T: DistributedLock + std::fmt::Debug> HuntressDeliveryStore for T {}

/// Shared state powering `build_router(state: Arc<WorkflowState>)`.
pub struct WorkflowState {
    /// The check of the installation's cluster key, which the routes its own services call
    /// are behind.
    pub cluster_key: Arc<ClusterKeyAuthorization>,
    /// The server's product switches (Admin Dashboard > Settings > Products, or the
    /// `SERVER_PRODUCTS` starting value until an admin saves), read for each request of the
    /// routes Node refuses while Workflows is switched off
    /// (`ServerProductRoutes.refuseWhileOff(ProductKey.Workflows)`). `None` reads no
    /// switches: every product is on, as for a state of tests, which has no database.
    pub server_products: Option<ServerProducts>,
    /// Workflow & log persistence store.
    pub store: Arc<dyn WorkflowStore>,
    /// Workflow job queue.
    pub queue: Arc<dyn WorkflowQueue>,
    /// BaseModel record store (for private-record checks & `/run-records`).
    pub model_store: Arc<dyn BaseModelStore>,
    /// Workflow execution engine.
    pub engine: Arc<WorkflowEngine>,
    /// Optional in-memory store handle for schedule reconciliation bookkeeping.
    pub schedule_reconciler: Mutex<BTreeMap<String, Option<String>>>,
    /// Where each Huntress delivery that started a run is remembered for a week, so a
    /// delivery sent again starts nothing more: Valkey, which every replica shares, as
    /// Node keeps them in its GlobalCache.
    pub huntress_deliveries: Arc<dyn HuntressDeliveryStore>,
    /// Authorized member tokens -> [`AuthenticatedMember`] (for operator routes in tests).
    pub member_tokens: Mutex<BTreeMap<String, AuthenticatedMember>>,
    /// Optional [`ou_base_api::AuthResolver`] (e.g. `PgAuthResolver`) authenticating real
    /// signed-in users (`user-token` cookie or `Authorization: Bearer`), API keys, and MCP
    /// delegation tokens on member routes.
    pub auth_resolver: Option<Arc<dyn AuthResolver>>,
}

impl fmt::Debug for WorkflowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkflowState")
            .field("server_products", &self.server_products)
            .field("store", &self.store)
            .field("queue", &self.queue)
            .field("model_store", &self.model_store)
            .field("engine", &self.engine)
            .field("huntress_deliveries", &self.huntress_deliveries)
            .field("has_auth_resolver", &self.auth_resolver.is_some())
            .finish()
    }
}

impl WorkflowState {
    /// Creates an in-memory `WorkflowState` configured with `cluster_key`, for tests.
    #[cfg(any(test, feature = "testkit"))]
    pub fn in_memory(
        cluster_key: &str,
        store: Arc<crate::engine::InMemoryWorkflowStore>,
        queue: Arc<crate::engine::InMemoryWorkflowQueue>,
        model_store: Arc<crate::components::InMemoryBaseModelStore>,
    ) -> Self {
        let store_dyn: Arc<dyn WorkflowStore> = store;
        let queue_dyn: Arc<dyn WorkflowQueue> = queue;
        let model_dyn: Arc<dyn BaseModelStore> = model_store;
        let mut engine = WorkflowEngine::in_memory(Arc::clone(&store_dyn), Arc::clone(&queue_dyn));
        engine.model_store = Arc::clone(&model_dyn);
        Self {
            cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_key), "unused"),
            server_products: None,
            store: store_dyn,
            queue: queue_dyn,
            model_store: model_dyn,
            engine: Arc::new(engine),
            schedule_reconciler: Mutex::new(BTreeMap::new()),
            huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(1)),
            member_tokens: Mutex::new(BTreeMap::new()),
            auth_resolver: None,
        }
    }

    /// Reads the server's product switches for each request of the routes Node refuses
    /// while Workflows is switched off.
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.server_products = Some(products);
        self
    }

    /// Configures an [`ou_base_api::AuthResolver`] so member routes authenticate real sessions,
    /// API keys, and project permissions in addition to test `member_tokens`.
    pub fn with_auth_resolver(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.auth_resolver = Some(resolver);
        self
    }

    /// Registers a bearer token representing an authenticated project member (for tests/adapters).
    #[cfg(any(test, feature = "testkit"))]
    pub fn register_member_token(&self, token: impl Into<String>, member: AuthenticatedMember) {
        self.member_tokens.lock().insert(token.into(), member);
    }

    /// Reads the reconciled cron schedule recorded for `workflow_id`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn reconciled_schedule(&self, workflow_id: &str) -> Option<Option<String>> {
        self.schedule_reconciler.lock().get(workflow_id).cloned()
    }
}

/// Builds the complete Axum 0.8 router mounting all `/workflow/*` and legacy
/// `/api/huntress/webhook/{secretkey}` routes.
pub fn build_router(state: Arc<WorkflowState>) -> Router {
    let public_trigger_router = Router::new()
        .route(
            "/workflow/trigger/{secretkey}",
            get(handle_public_webhook_trigger)
                .post(handle_public_webhook_trigger)
                .options(handle_public_webhook_trigger),
        )
        .layer(DefaultBodyLimit::max(PUBLIC_WEBHOOK_MAX_BODY_BYTES));

    // The Huntress trigger's address (`HUNTRESS_TRIGGER_PATH`), and the one Huntress
    // connections had before they became workflows (`HUNTRESS_WEBHOOK_ROUTE`). Their
    // bodies are held to the App's own limit, as Node's JSON parser holds them: the
    // handler refuses one larger than any Huntress event itself, with its own sentence.
    let huntress_router = Router::new()
        .route(
            "/workflow/huntress/{secretkey}",
            post(handle_huntress_webhook),
        )
        .route(
            "/api/huntress/webhook/{secretkey}",
            post(handle_huntress_webhook),
        )
        .layer(DefaultBodyLimit::max(PUBLIC_WEBHOOK_MAX_BODY_BYTES));

    let from_own_services = state.cluster_key.guard(
        Router::new()
            .route(
                "/workflow/update/{workflowId}",
                post(handle_update_workflow),
            )
            .route(
                "/workflow/incoming-email/deliver",
                post(handle_incoming_email_delivery),
            )
            .route(
                "/workflow/model/{projectId}/{modelId}/{eventType}",
                post(handle_model_trigger),
            ),
    );

    Router::new()
        // POST-only CSRF guard: GET returns 405 Method Not Allowed automatically.
        .route("/workflow/manual/run/{workflowId}", post(handle_manual_run))
        .route(
            "/workflow/manual/run-again/{workflowLogId}",
            post(handle_manual_run_again),
        )
        .route("/workflow/run-step/{workflowId}", post(handle_run_step))
        .route(
            "/workflow/step-samples/{workflowId}",
            post(handle_step_samples),
        )
        .route(
            "/workflow/run-records/{workflowId}",
            post(handle_run_records),
        )
        .route(
            "/workflow/model-schema/{tableName}",
            get(handle_model_schema),
        )
        .route(
            "/api/workflow-variable/{id}/refresh-oauth-token",
            post(handle_refresh_oauth_token),
        )
        .merge(from_own_services)
        .merge(public_trigger_router)
        .merge(huntress_router)
        .with_state(state)
}

// ============================================================================
// Security Helpers: Header Stripping, Member Auth
// ============================================================================

/// The headers whose repeats Node's `http.IncomingMessage` drops, keeping the first.
const NODE_FIRST_VALUE_HEADERS: &[&str] = &[
    "age",
    "authorization",
    "content-length",
    "content-type",
    "etag",
    "expires",
    "from",
    "host",
    "if-modified-since",
    "if-unmodified-since",
    "last-modified",
    "location",
    "max-forwards",
    "proxy-authorization",
    "referer",
    "retry-after",
    "server",
    "user-agent",
];

/// A request header as Node's `req.headers` holds it: its bytes read as Latin-1, as
/// Node's HTTP parser reads them; a repeated header's values joined with `", "` (`"; "`
/// for `cookie`), or only its first for the headers Node holds once; and `set-cookie`
/// always as a list.
fn node_header_value(headers: &HeaderMap, name: &str) -> Option<JsValue> {
    let mut values = headers.get_all(name).iter().map(|value| {
        value
            .as_bytes()
            .iter()
            .copied()
            .map(char::from)
            .collect::<String>()
    });
    let first = values.next()?;
    let all = std::iter::once(first.clone()).chain(values);
    Some(match name {
        "set-cookie" => JsValue::Array(all.map(JsValue::String).collect()),
        "cookie" => JsValue::String(all.collect::<Vec<_>>().join("; ")),
        _ if NODE_FIRST_VALUE_HEADERS.contains(&name) => JsValue::String(first),
        _ => JsValue::String(all.collect::<Vec<_>>().join(", ")),
    })
}

/// A request header as Node's `WebhookVerification` reads one: its text, trimmed, and
/// nothing for a header Node holds as a list.
fn node_header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    node_header_value(headers, name).and_then(|value| Some(value.as_str()?.trim().to_string()))
}

/// The request's headers as Node's `req.headers` holds them (see [`node_header_value`]),
/// without the cluster key's (`ClusterKeyAuthorization.withoutClusterKeyHeaders`): what a
/// public webhook hands a run never holds what OneUptime's services call each other with.
pub fn strip_cluster_key_headers(headers: &HeaderMap) -> JsObject {
    let headers = ClusterKeyAuthorization::without_cluster_key_headers(headers);
    headers
        .keys()
        .filter_map(|name| {
            Some((
                name.to_string(),
                node_header_value(&headers, name.as_str())?,
            ))
        })
        .collect()
}

// ============================================================================
// Member routes: who may use them, as Node's middleware and CommonAPI decide
// ============================================================================

/// `UserMiddleware`'s answer to a session token that is no session's.
const ACCESS_TOKEN_INVALID_MESSAGE: &str =
    "AccessToken is invalid or expired. Please refresh your token.";

/// `DatabaseCommonInteractionPropsUtil.AUTHENTICATION_REQUIRED_MESSAGE`.
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// `CommonAPI.assertAuthenticatedProjectMember`'s answer when no project is named.
const PROJECT_ID_REQUIRED_MESSAGE: &str = "Project ID is required";

/// CommonAPI's refusal of a project the member is not in, and of a resource of another
/// project or none.
const NOT_AUTHORIZED_FOR_PROJECT_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// `WORKFLOW_RUN_REFUSED_MESSAGE` (Common/Types/Workflow/WorkflowRunPermissions.ts).
const WORKFLOW_RUN_REFUSED_MESSAGE: &str = "You do not have permission to run this workflow.";

/// `WORKFLOW_STEP_RUN_REFUSED_MESSAGE`.
const WORKFLOW_STEP_RUN_REFUSED_MESSAGE: &str =
    "Running one step on its own takes permission to edit this workflow.";

/// A decision on a request for approval by somebody who runs no workflow of the project
/// (`WORKFLOW_APPROVAL_DECIDE_DENIED_MESSAGE`).
const WORKFLOW_APPROVAL_DECIDE_DENIED_MESSAGE: &str =
    "You do not have permission to approve or reject workflow approval steps in this project.";

/// And by somebody who runs others of the project's workflows, not this one.
const WORKFLOW_APPROVAL_REFUSED_MESSAGE: &str =
    "You do not have permission to run this workflow, so you cannot approve or reject its requests.";

/// What `StepSamplesAPI` says to a member who cannot read the workflow's runs.
const STEP_SAMPLES_READ_REFUSED_MESSAGE: &str =
    "You do not have permission to read this workflow's runs.";

/// A member route's request as its handler gets it: the body Node's parsers leave, and
/// the member whose session it carries, if any.
struct MemberRequest {
    body: JsValue,
    session: Option<AuthenticatedMember>,
    /// What the session's resolver read of the caller, when one read it.
    props: Option<InteractionProps>,
}

/// Who may do what with a workflow. Its update list says who changes one
/// (`WORKFLOW_EDIT_PERMISSIONS`), and with it who runs one.
const WORKFLOW: ModelPermissions = ModelPermissions::from_ir(table_permissions::WORKFLOW);

/// Who may do what with the runs of a workflow.
const WORKFLOW_LOG: ModelPermissions = ModelPermissions::from_ir(table_permissions::WORKFLOW_LOG);

/// The roles that run workflows without changing them (`WORKFLOW_RUN_ONLY_PERMISSIONS`).
const WORKFLOW_RUN_ONLY_PERMISSIONS: &[&str] = &["WorkflowMember"];

/// What runs before a member route's handler: StartServer's body parsers,
/// `UserMiddleware.getUserMiddleware`, and on the routes behind it
/// `ServerProductRoutes.refuseWhileOff(ProductKey.Workflows)`.
async fn member_request(
    state: &WorkflowState,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
    refuses_while_off: bool,
) -> Result<MemberRequest, Response> {
    let body = parse_request_body(headers, raw_body)?;
    let (session, props) = read_session_and_props(state, raw_query, headers, Some(&body)).await?;
    if refuses_while_off {
        refuse_while_workflows_off(state).await?;
    }
    Ok(MemberRequest {
        body,
        session,
        props,
    })
}

/// `ServerProductRoutes.refuseWhileOff(ProductKey.Workflows)`: while the server has
/// Workflows switched off, the route is refused before its handler reads anything, with
/// what Express's error handler answers the `ProductSwitchedOffException` it is handed - a
/// 403, `getProductOffMessage`'s words in `error`. The switch is read for every request
/// (kept for `OFF_PRODUCTS_CACHE_TTL_MS`, as Node keeps it), so switching it takes effect
/// without a restart.
async fn refuse_while_workflows_off(state: &WorkflowState) -> Result<(), Response> {
    let Some(products) = &state.server_products else {
        return Ok(());
    };
    products
        .assert_product_is_on(ProductKey::Workflows)
        .await
        .map_err(|refusal| next_err(&refusal))
}

fn db_error_to_workflow_response(err: DbError) -> Response {
    let wire = middleware_error_answer(&err, None);
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, Json(Value::Object(wire.body))).into_response();
    if let Some(seconds) = wire
        .retry_after
        .and_then(|value| HeaderValue::from_str(&value).ok())
    {
        response.headers_mut().insert(header::RETRY_AFTER, seconds);
    }
    response
}

/// Whether the caller holds one of `accepted`, permissions to change or run a workflow
/// (`CallerPermission.holdsAnyOf`): a grant of one of them, or of the wildcard that edits every
/// operational resource, and no block without labels on any of them. A block on the wildcard
/// takes away the wildcard alone.
fn holds_any_of(held: &HeldPermissions, accepted: &[&str]) -> bool {
    held.find_table_wide_block(accepted).is_none()
        && held.is_granted_any(accepted, WORKFLOW.wildcard(DatabaseRequestType::Update))
}

/// Whether the caller may read the runs of workflows, by the permissions of the runs' own table
/// (`CommonAPI.assertCanReadTable`), as the list of a workflow's runs asks it.
fn assert_may_read_runs(props: &InteractionProps) -> Result<(), DbError> {
    assert_can_operate_on_table(
        &WORKFLOW_LOG,
        props,
        DatabaseRequestType::Read,
        STEP_SAMPLES_READ_REFUSED_MESSAGE,
    )
}

fn member_from_interaction_props(props: &InteractionProps) -> Option<AuthenticatedMember> {
    if props.user_type == UserType::Public
        && props.user_id.is_none()
        && props.api_key_id.is_none()
        && !props.is_master_admin
        && !props.is_root
    {
        return None;
    }

    let is_api_key = props.user_type == UserType::Api
        || props.api_key_id.is_some()
        || props.api_key_name.is_some();
    let user_id = props
        .user_id
        .clone()
        .filter(|id| !is_api_key && !id.trim().is_empty());
    let api_key_id = props.api_key_id.clone().filter(|id| !id.trim().is_empty());
    let project_id = props.normalized_tenant_id().unwrap_or_default();

    let can_write = !props.is_read_only_credential;
    if props.is_root || props.is_master_admin {
        return Some(AuthenticatedMember {
            user_id,
            api_key_id,
            project_id,
            can_run_workflows: can_write,
            can_edit_workflows: can_write,
            can_read_logs: true,
        });
    }

    let held = RbacEngine::held_permissions_for(props, props.tenant_id.as_deref());
    let edits = WORKFLOW.names(DatabaseRequestType::Update);
    let runs = [edits.as_slice(), WORKFLOW_RUN_ONLY_PERMISSIONS].concat();
    Some(AuthenticatedMember {
        user_id,
        api_key_id,
        project_id,
        can_run_workflows: can_write && holds_any_of(&held, &runs),
        can_edit_workflows: can_write && holds_any_of(&held, &edits),
        can_read_logs: assert_may_read_runs(props).is_ok(),
    })
}

/// The member whose session a request carries, as `UserMiddleware.getUserMiddleware` reads it:
/// checks test `member_tokens` first, then delegates to `state.auth_resolver` (supporting
/// `user-token` cookie, `Authorization: Bearer`, `apikey`, and MCP delegation) when configured.
async fn read_session(
    state: &WorkflowState,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    body: Option<&JsValue>,
) -> Result<Option<AuthenticatedMember>, Response> {
    Ok(read_session_and_props(state, raw_query, headers, body)
        .await?
        .0)
}

/// [`read_session`], with what the resolver read of the caller when one read it: the grants a
/// run by hand is asked against ([`WorkflowStore::assert_may_run_by_hand`]).
async fn read_session_and_props(
    state: &WorkflowState,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    body: Option<&JsValue>,
) -> Result<(Option<AuthenticatedMember>, Option<InteractionProps>), Response> {
    if let Some(token) = node_header_text(headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer ").map(str::to_string))
    {
        if let Some(member) = state.member_tokens.lock().get(&token).cloned() {
            return Ok((Some(member), None));
        }
    }

    if let Some(resolver) = &state.auth_resolver {
        let input = auth_input(raw_query, headers, body);
        let props = resolve_user_middleware(resolver.as_ref(), &input)
            .await
            .map_err(|refusal| db_error_to_workflow_response(refusal.error))?;
        return Ok((member_from_interaction_props(&props), Some(props)));
    }

    let Some(token) = node_header_text(headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer ").map(str::to_string))
    else {
        return Ok((None, None));
    };
    let member = state.member_tokens.lock().get(&token).cloned();
    member
        .map(|member| (Some(member), None))
        .ok_or_else(|| json_err(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_INVALID_MESSAGE))
}

/// What the resolver reads of a request: its query, headers and parsed body.
fn auth_input(
    raw_query: Option<&str>,
    headers: &HeaderMap,
    body: Option<&JsValue>,
) -> AuthRequestInput {
    let query_params: HashMap<String, String> = express_query(raw_query)
        .into_iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_owned())))
        .collect();
    AuthRequestInput {
        path_params: HashMap::new(),
        query_params,
        headers: headers.clone(),
        body: body.and_then(JsValue::as_object).cloned().map(Map::from),
    }
}

/// `CommonAPI.assertAuthenticatedProjectMember`: a signed-in user belonging to the project
/// the request names. API keys are authenticated credentials rather than signed-in people,
/// so they receive 422 (`NOT_AUTHORIZED_FOR_PROJECT_MESSAGE`), matching Node.
fn assert_project_member(
    request: &MemberRequest,
    raw_query: Option<&str>,
    headers: &HeaderMap,
) -> Result<AuthenticatedMember, Response> {
    let Some(member) = request.session.clone() else {
        return Err(json_err(
            StatusCode::UNAUTHORIZED,
            AUTHENTICATION_REQUIRED_MESSAGE,
        ));
    };
    let Some(project_id) = requested_project(raw_query, headers, &request.body) else {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            PROJECT_ID_REQUIRED_MESSAGE,
        ));
    };
    let is_signed_in_user = member
        .user_id
        .as_deref()
        .is_some_and(|id| !id.trim().is_empty())
        && member.api_key_id.is_none();
    let has_tenant_access = request.props.as_ref().is_none_or(|props| {
        props.user_type != UserType::Api && props.tenant_access(&project_id).is_some()
    });
    if !is_signed_in_user || !has_tenant_access || !same_project_id(&project_id, &member.project_id)
    {
        return Err(not_authorized_for_project());
    }
    Ok(member)
}

/// Whether two project IDs refer to the same project: RFC 4122 UUIDs compare canonically
/// (ignoring case and surrounding whitespace, matching `ou-base-api`'s normalized `tenant_id`),
/// while non-UUID synthetic IDs compare literally.
pub(super) fn same_project_id(requested: &str, member_project: &str) -> bool {
    if requested == member_project {
        return true;
    }
    match (
        Uuid::parse_str(requested.trim()),
        Uuid::parse_str(member_project.trim()),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// `ProjectMiddleware.getProjectId`: the first of the query's `tenantid`, the `tenantid`
/// and `projectid` headers and the body's `projectId` that is set. One that is not text
/// is `new ObjectID(value)`'s empty id, which is no project's.
fn requested_project(
    raw_query: Option<&str>,
    headers: &HeaderMap,
    body: &JsValue,
) -> Option<String> {
    let query = express_query(raw_query);
    [
        query.get("tenantid").cloned(),
        node_header_value(headers, "tenantid"),
        node_header_value(headers, "projectid"),
        body.get("projectId").cloned(),
    ]
    .into_iter()
    .flatten()
    .find(crate::js::is_truthy)
    .map(|id| id.as_str().unwrap_or_default().to_string())
}

/// `WorkflowRunAccess.assertMayRunWorkflow`'s first question: does the member hold a
/// permission that runs workflows.
fn assert_may_run(member: &AuthenticatedMember) -> Result<(), Response> {
    if member.can_run_workflows {
        return Ok(());
    }
    Err(json_err(
        StatusCode::UNPROCESSABLE_ENTITY,
        WORKFLOW_RUN_REFUSED_MESSAGE,
    ))
}

/// `WorkflowRunAccess`'s questions past the permission, asked of the store when the session's
/// resolver read the caller: they hold what `wf` runs as, and `wf` is one their grant reaches.
async fn assert_may_run_by_hand(
    state: &WorkflowState,
    request: &MemberRequest,
    member: &AuthenticatedMember,
    wf: &WorkflowDefinition,
    one_step: bool,
) -> Result<(), Response> {
    let Some(props) = request.props.as_ref() else {
        return Ok(());
    };
    let access = RunByHand {
        props,
        may_edit: member.can_edit_workflows,
        may_run_only: member.can_run_workflows,
        run_only_permissions: WORKFLOW_RUN_ONLY_PERMISSIONS,
        one_step,
        action: RunAsAction::Run,
        refusal: if one_step {
            WORKFLOW_STEP_RUN_REFUSED_MESSAGE
        } else {
            WORKFLOW_RUN_REFUSED_MESSAGE
        },
    };
    state
        .store
        .assert_may_run_by_hand(wf, &access)
        .await
        .map_err(error_answer)
}

/// The workflow a route names, if it is in the member's project: CommonAPI's
/// `assertResourceBelongsToProject` refuses one of another project and one that does not
/// exist alike, so a route cannot tell which ids exist.
async fn workflow_in_project(
    state: &WorkflowState,
    member: &AuthenticatedMember,
    workflow_id: &str,
) -> Result<WorkflowDefinition, Response> {
    let workflow = state
        .store
        .get_workflow(workflow_id)
        .await
        .map_err(error_answer)?;
    workflow
        .filter(|wf| same_project_id(&wf.project_id, &member.project_id))
        .ok_or_else(not_authorized_for_project)
}

fn not_authorized_for_project() -> Response {
    json_err(
        StatusCode::UNPROCESSABLE_ENTITY,
        NOT_AUTHORIZED_FOR_PROJECT_MESSAGE,
    )
}

/// A refusal from a store or the queue, answered as Node answers the exception it stands
/// for (ExceptionCode): BadDataException 400, NotAuthorizedException 422,
/// NotFoundException 404, TimeoutException 408, PayloadTooLargeException 413,
/// ServiceUnavailableException 503. A failure within OneUptime is answered 500 without what
/// failed, which is for the log.
fn error_answer(error: WorkflowError) -> Response {
    if let WorkflowError::Internal(detail) = error {
        return next_err(&DbError::Database(detail));
    }
    let status =
        StatusCode::from_u16(error.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_err(status, &error.to_string())
}

/// The answer of a handler written as `Result<Response, Response>`: its answer, or its
/// refusal.
fn answer(result: Result<Response, Response>) -> Response {
    let (Ok(answer) | Err(answer)) = result;
    answer
}

/// A run of `workflow_id` with `data`, and nothing else set.
fn run_request(workflow_id: String, data: JsValue) -> ExecuteWorkflowRequest {
    ExecuteWorkflowRequest {
        workflow_id,
        workflow_log_id: None,
        data,
        is_test_run: false,
        is_dry_run: false,
        call_chain: Vec::new(),
        run_only_component_id: None,
        pinned_step_outputs: BTreeMap::new(),
        resume_state: None,
        started_by_user_id: None,
        caller_run_as: None,
        timeout_ms: None,
        fail_on_unresolved_references: false,
        record_trigger_chain: Vec::new(),
    }
}

/// Queues `request` to run now through `enqueue_workflow_run` (`QueueWorkflow.addWorkflowToQueue`),
/// enforcing archived / enabled / blocked-project / plan gates and writing the `Scheduled`
/// `WorkflowLog` row before putting the `Workflow:Run` job on the queue.
async fn enqueue_run(
    state: &WorkflowState,
    request: ExecuteWorkflowRequest,
) -> Result<(), Response> {
    crate::engine::enqueue_workflow_run(state.store.as_ref(), state.queue.as_ref(), request, None)
        .await
        .map(|_| ())
        .map_err(error_answer)
}

/// `{ "status": "Scheduled" }`: a run was queued.
fn scheduled() -> Response {
    (StatusCode::OK, Json(json!({ "status": "Scheduled" }))).into_response()
}

fn json_err(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "message": message }))).into_response()
}

/// What Express's error handler answers an error a route hands to `next(err)`: the reason
/// in `error`, at its status, with `Retry-After` when carried.
fn next_err(error: &DbError) -> Response {
    let wire = route_error_answer(error, None);
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, Json(Value::Object(wire.body))).into_response();
    if let Some(seconds) = wire
        .retry_after
        .and_then(|value| HeaderValue::from_str(&value).ok())
    {
        response.headers_mut().insert(header::RETRY_AFTER, seconds);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    // Response.sendErrorResponse answers each exception with its ExceptionCode.
    #[test]
    fn store_and_queue_refusals_are_answered_with_nodes_statuses() {
        let cases = [
            (WorkflowError::BadData("a".into()), StatusCode::BAD_REQUEST),
            (
                WorkflowError::CyclicWorkflow("a".into()),
                StatusCode::BAD_REQUEST,
            ),
            (
                WorkflowError::PrivateRecordRefused("a".into()),
                StatusCode::BAD_REQUEST,
            ),
            (
                WorkflowError::ColumnRefused {
                    column: "a".into(),
                    message: "a".into(),
                },
                StatusCode::BAD_REQUEST,
            ),
            (
                WorkflowError::NotAuthorized("a".into()),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                WorkflowError::StepRefused("a".into()),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                WorkflowError::PaymentRequired("a".into()),
                StatusCode::PAYMENT_REQUIRED,
            ),
            (WorkflowError::NotFound("a".into()), StatusCode::NOT_FOUND),
            (
                WorkflowError::Timeout("a".into()),
                StatusCode::REQUEST_TIMEOUT,
            ),
            (
                WorkflowError::PayloadTooLarge("a".into()),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
            (
                WorkflowError::ServiceUnavailable("a".into()),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                WorkflowError::Internal("a".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (error, status) in cases {
            assert_eq!(error_answer(error).status(), status);
        }
    }

    #[tokio::test]
    async fn db_error_to_workflow_response_preserves_statuses_headers_and_hides_db_internals(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cases = [
            (
                DbError::NotAuthenticated("sign in".into()),
                StatusCode::UNAUTHORIZED,
            ),
            (
                DbError::PaymentRequired("upgrade plan".into()),
                StatusCode::PAYMENT_REQUIRED,
            ),
            (DbError::Forbidden("blocked".into()), StatusCode::FORBIDDEN),
            (DbError::NotFound("gone".into()), StatusCode::NOT_FOUND),
            (
                DbError::TenantNotFound("missing tenant".into()),
                StatusCode::METHOD_NOT_ALLOWED,
            ),
            (
                DbError::SsoRequired("use sso".into()),
                StatusCode::NOT_ACCEPTABLE,
            ),
            (DbError::Conflict("conflict".into()), StatusCode::CONFLICT),
            (
                DbError::NotAuthorized("denied".into()),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                DbError::TooManyRequests("slow down".into()),
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (
                DbError::ServiceUnavailable("try again".into()),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                DbError::QueryTimeout("timed out".into()),
                StatusCode::GATEWAY_TIMEOUT,
            ),
        ];
        for (err, expected) in cases {
            assert_eq!(db_error_to_workflow_response(err).status(), expected);
        }

        // Retry-After propagates on both middleware and next_err responses.
        let limited = DbError::TooManyRequestsWithRetryAfter {
            message: "rate limited".into(),
            retry_after_secs: 42,
        };
        let mw_resp = db_error_to_workflow_response(limited.clone());
        assert_eq!(mw_resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            mw_resp
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("42")
        );
        let next_resp = next_err(&limited);
        assert_eq!(next_resp.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            next_resp
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("42")
        );

        // Internal database error text is never echoed to the caller.
        let db_resp = db_error_to_workflow_response(DbError::Database(
            "secret sql constraint details".into(),
        ));
        assert_eq!(db_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = axum::body::to_bytes(db_resp.into_body(), 16_384).await?;
        let text = String::from_utf8_lossy(&body);
        assert!(
            !text.contains("secret sql constraint details"),
            "leaked db details: {text}"
        );
        Ok(())
    }

    #[test]
    fn member_from_interaction_props_keeps_user_id_and_api_key_id_apart(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project = Uuid::new_v4().to_string();
        let key_id = Uuid::new_v4().to_string();
        let mut api_props = InteractionProps::for_api_key(&project, &key_id, Some("Runner Key"));
        api_props.user_tenant_access_permission.insert(
            project.clone(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![ou_db_pg::UserPermission::allow("WorkflowAdmin")],
                is_sso_sign_in_awaited: false,
            },
        );
        let member = member_from_interaction_props(&api_props)
            .ok_or("API key principal should resolve for MCP/shared checks")?;
        assert_eq!(member.user_id, None);
        assert_eq!(member.api_key_id.as_deref(), Some(key_id.as_str()));
        assert!(member.can_run_workflows);
        assert!(member.can_edit_workflows);

        let disabled_wf = WorkflowDefinition {
            id: Uuid::new_v4().to_string(),
            project_id: project,
            name: "Disabled".to_string(),
            is_enabled: false,
            is_archived: false,
            trigger_id: Some("manual".to_string()),
            trigger_arguments: Map::new(),
            webhook_secret_key: None,
            webhook_signing_secret: None,
            incoming_email_secret_key: None,
            run_as: crate::types::WorkflowRunAs::Default,
            graph: crate::types::WorkflowGraph {
                nodes: Vec::new(),
                edges: Vec::new(),
            },
        };
        let err = member_run(disabled_wf, member, JsObject::new().into());
        assert!(
            err.is_err(),
            "member_run must refuse disabled workflow without a user_id"
        );
        Ok(())
    }
}
