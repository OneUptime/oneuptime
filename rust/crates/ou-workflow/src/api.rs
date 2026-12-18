//! HTTP API router (`/workflow/*` and `/api/huntress/webhook/{secretkey}`) enforcing
//! cluster-key auth, POST-only CSRF protection, 50 MiB public webhook body caps,
//! cluster-key header stripping, all 5 webhook verification handshakes, Huntress raw-body
//! HMAC verification, BaseModel `on-create-or-update` fanout, `listen-on` filtering,
//! and private incident/alert/episode refusal.

use crate::components::{
    pascal_case_to_dashes, workflow_private_record_refusal, BaseModelStore, PRIVATE_RECORD_TABLES,
};
use crate::engine::{RunByHand, WorkflowEngine, WorkflowQueue, WorkflowStore};
use crate::huntress::ParsedWebhook;
use crate::record_events::is_update_watched;
use crate::redaction::WORKFLOW_LOG_REDACTED_VALUE;
use crate::run_records::{
    as_cannot_read, resolve_run_record_values, search_run_records, NOT_A_RECORD_TRIGGER_MESSAGE,
    RUN_RECORD_SEARCH_MAX_LENGTH, SEARCH_TOO_LONG_MESSAGE,
};
use crate::template::RefreshNowRefusal;
use crate::types::{ExecuteWorkflowRequest, WorkflowDefinition, WorkflowError};
use axum::{
    body::Bytes,
    extract::{
        ConnectInfo, DefaultBodyLimit, FromRequestParts, OriginalUri, Path, RawQuery, State,
    },
    http::{header, request::Parts, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use ou_base_api::router::route_error_answer;
use ou_base_api::{resolve_user_middleware, AuthRequestInput, AuthResolver};
use ou_cache::DistributedLock;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{DbError, InteractionProps, UserType};
use ou_http_kit::{encode_cluster_key_header_value, is_shipped_secret_value, CLUSTER_KEY_HEADER};
use ou_schema_ir::{find_pg_table, pg_tables, PgColumnDescriptor, PgTableDescriptor};
use ou_security::ClusterKeyAuthorization;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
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
    /// Authenticated user ID.
    pub user_id: String,
    /// The project the member belongs to: the one tenant its permissions name.
    pub project_id: String,
    /// Whether the member may run the project's workflows: a run permission
    /// (`WORKFLOW_RUN_ONLY_PERMISSIONS`) that reaches them.
    pub can_run_workflows: bool,
    /// Whether the member may edit the project's workflows (`WORKFLOW_EDIT_PERMISSIONS`),
    /// which also lets it run them, and run one step on its own.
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
    /// Expected internal cluster key secret (validated via `encode_cluster_key_header_value`).
    pub cluster_key: String,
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
    /// The server's cluster key check, whose wrong-key limit every route that takes the
    /// cluster key keeps (`WrongClusterKeyLimit`: 10 different wrong keys per 15 minutes per
    /// address, in the counter every server shares). `None` counts nothing, as for a state of
    /// tests.
    pub cluster_key_authorization: Option<Arc<ClusterKeyAuthorization>>,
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
    #[cfg(any(test, feature = "testing"))]
    pub fn in_memory(
        cluster_key: impl Into<String>,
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
            cluster_key: cluster_key.into(),
            server_products: None,
            store: store_dyn,
            queue: queue_dyn,
            model_store: model_dyn,
            engine: Arc::new(engine),
            schedule_reconciler: Mutex::new(BTreeMap::new()),
            huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(1)),
            member_tokens: Mutex::new(BTreeMap::new()),
            auth_resolver: None,
            cluster_key_authorization: None,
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
    pub fn register_member_token(&self, token: impl Into<String>, member: AuthenticatedMember) {
        self.member_tokens.lock().insert(token.into(), member);
    }

    /// Reads the reconciled cron schedule recorded for `workflow_id`.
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

    Router::new()
        .route(
            "/workflow/update/{workflowId}",
            post(handle_update_workflow),
        )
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
            "/workflow/incoming-email/deliver",
            post(handle_incoming_email_delivery),
        )
        .route(
            "/workflow/model/{projectId}/{modelId}/{eventType}",
            post(handle_model_trigger),
        )
        .route(
            "/api/workflow-variable/{id}/refresh-oauth-token",
            post(handle_refresh_oauth_token),
        )
        .merge(public_trigger_router)
        .merge(huntress_router)
        .with_state(state)
}

// ============================================================================
// Security Helpers: Cluster-Key Auth, Header Stripping, Member Auth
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
fn node_header_value(headers: &HeaderMap, name: &str) -> Option<Value> {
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
        "set-cookie" => Value::Array(all.map(Value::String).collect()),
        "cookie" => Value::String(all.collect::<Vec<_>>().join("; ")),
        _ if NODE_FIRST_VALUE_HEADERS.contains(&name) => Value::String(first),
        _ => Value::String(all.collect::<Vec<_>>().join(", ")),
    })
}

/// A request header as Node's `WebhookVerification` reads one: its text, trimmed, and
/// nothing for a header Node holds as a list.
fn node_header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    node_header_value(headers, name).and_then(|value| Some(value.as_str()?.trim().to_string()))
}

/// The request's headers as Node's `req.headers` holds them (see [`node_header_value`]),
/// without `CLUSTER_KEY_HEADER` and `x-{CLUSTER_KEY_HEADER}`, as Node's
/// `ClusterKeyAuthorization.withoutClusterKeyHeaders` hands them to a run: public webhook
/// requests can never pass internal service credentials into workflow runs.
pub fn strip_cluster_key_headers(headers: &HeaderMap) -> Map<String, Value> {
    let prefixed = format!("x-{CLUSTER_KEY_HEADER}");
    headers
        .keys()
        .map(|name| name.as_str())
        .filter(|name| *name != CLUSTER_KEY_HEADER && *name != prefixed)
        .filter_map(|name| Some((name.to_string(), node_header_value(headers, name)?)))
        .collect()
}

/// The connection's address, when the server handed it over (`ConnectInfo`): who a client is
/// counted as when no trusted proxy wrote its address.
struct ClientPeer(Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientPeer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0.ip()),
        ))
    }
}

/// `CLUSTER_KEY_IN_URL_MESSAGE` (Server/Middleware/ClusterKeyAuthorization.ts). The header is
/// named through `CLUSTER_KEY_HEADER`: ou-http-kit's `cluster_key` module alone writes its name
/// (packages/Common's ClusterKeyGuard).
fn cluster_key_in_url_message() -> String {
    format!(
        "OneUptime takes the cluster key only in the \"{CLUSTER_KEY_HEADER}\" request header, never in the URL, which proxies and access logs keep. Send it in the header, and if it was sent in a URL, change ONEUPTIME_SECRET on the OneUptime app and on every service that uses it."
    )
}

/// `CLUSTER_KEY_NOT_FOUND_MESSAGE`.
fn cluster_key_not_found_message() -> String {
    format!(
        "Cluster key not found. OneUptime's services send it in the \"{CLUSTER_KEY_HEADER}\" request header."
    )
}

/// `SHIPPED_CLUSTER_KEY_MESSAGE`.
const SHIPPED_CLUSTER_KEY_MESSAGE: &str = r#"This cluster key is a value the OneUptime repository ships ("secret", or a "please-change-this-to-random-value" placeholder), so OneUptime does not accept it. Set ONEUPTIME_SECRET to the same long random value on the OneUptime app and on this service."#;

/// `INVALID_CLUSTER_KEY_MESSAGE`.
const INVALID_CLUSTER_KEY_MESSAGE: &str = "Invalid cluster key provided";

/// Node's `ClusterKeyAuthorization.isAuthorizedServiceMiddleware`, which refuses with a 400
/// (BadDataException) a request that names the key in its URL, sends none, sends a value
/// the repository ships, or sends a wrong one; and with a 429 a client that sent too many
/// different wrong keys (`WrongClusterKeyLimit`), whichever key it carries, once its key was
/// compared. `peer` is the connection's address, which the client is counted as when no
/// trusted proxy wrote one.
///
/// The key an installation whose `ONEUPTIME_SECRET` is a shipped value derives from its token
/// signing key is the server's to hand over as `cluster_key`
/// ([`ClusterKeyAuthorization::installation_cluster_key`]); without it, every key is refused.
async fn verify_cluster_key(
    state: &WorkflowState,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    raw_query: Option<&str>,
) -> Result<(), Response> {
    let names_the_key = express_query(raw_query).keys().any(|name| {
        let name: String = name
            .to_lowercase()
            .chars()
            .filter(|c| *c != '-' && *c != '_' && !crate::js::is_js_whitespace(*c))
            .collect();
        name == CLUSTER_KEY_HEADER || name == format!("x{CLUSTER_KEY_HEADER}")
    });
    if names_the_key {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            &cluster_key_in_url_message(),
        ));
    }

    // The key in the cluster-key header, else in its `x-` form (KEDA's): whichever is not empty.
    let presented = [
        CLUSTER_KEY_HEADER.to_string(),
        format!("x-{CLUSTER_KEY_HEADER}"),
    ]
    .iter()
    .filter_map(|name| node_header_value(headers, name))
    .find_map(|value| {
        value
            .as_str()
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    });
    let Some(presented) = presented else {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            &cluster_key_not_found_message(),
        ));
    };

    let decoded = decode_uri_component(&presented);
    if is_shipped_secret_value(Some(&presented))
        || decoded.is_some_and(|text| is_shipped_secret_value(Some(&text)))
    {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            SHIPPED_CLUSTER_KEY_MESSAGE,
        ));
    }

    // The installation's key as it travels: `encodeURIComponent(ONEUPTIME_SECRET)`.
    let accepted = encode_cluster_key_header_value(&state.cluster_key).is_ok_and(|expected| {
        presented.len() == expected.len()
            && bool::from(presented.as_bytes().ct_eq(expected.as_bytes()))
    });
    // Too many different wrong keys from this client: refused, whichever key this request
    // carries. A service that still holds an old key sends that one key, so it is never
    // refused for it, and a private network address is never counted.
    if let Some(authorization) = &state.cluster_key_authorization {
        if let Some(refusal) = authorization
            .refusal_for_wrong_keys(headers, peer, &presented, accepted)
            .await
        {
            return Err(refusal);
        }
    }
    if !accepted {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            INVALID_CLUSTER_KEY_MESSAGE,
        ));
    }
    Ok(())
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

/// What `StepSamplesAPI` says to a member who cannot read the workflow's runs.
const STEP_SAMPLES_READ_REFUSED_MESSAGE: &str =
    "You do not have permission to read this workflow's runs.";

/// A member route's request as its handler gets it: the body Node's parsers leave, and
/// the member whose session it carries, if any.
struct MemberRequest {
    body: Value,
    session: Option<AuthenticatedMember>,
    /// What the session's resolver read of the caller, when one read it.
    props: Option<InteractionProps>,
}

/// Permissions that allow editing workflows (and running them / individual steps).
const WORKFLOW_EDIT_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "EditWorkflow",
    "WorkflowAdmin",
    "EditAllOperationalResources",
];

/// Permissions that allow running workflows without editing them.
const WORKFLOW_RUN_ONLY_PERMISSIONS: &[&str] = &["WorkflowMember"];

/// Permissions that allow reading `WorkflowLog` records.
const WORKFLOW_READ_LOG_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ReadWorkflowLog",
    "WorkflowAdmin",
    "WorkflowMember",
    "ReadAllProjectResources",
    "ReadAllOperationalResources",
];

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
    let body = parse_request_body(headers, raw_body, false)?;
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
    let status = match &err {
        DbError::NotAuthenticated(_) => StatusCode::UNAUTHORIZED,
        DbError::Forbidden(_) => StatusCode::FORBIDDEN,
        DbError::NotAuthorized(_) => StatusCode::UNPROCESSABLE_ENTITY,
        DbError::BadData(_) => StatusCode::BAD_REQUEST,
        DbError::TenantNotFound(_) => StatusCode::METHOD_NOT_ALLOWED,
        DbError::SsoRequired(_) => StatusCode::NOT_ACCEPTABLE,
        DbError::NotFound(_) => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    json_err(status, &err.to_string())
}

fn member_from_interaction_props(props: &InteractionProps) -> Option<AuthenticatedMember> {
    if props.user_type == UserType::Public
        && props.user_id.is_none()
        && !props.is_master_admin
        && !props.is_root
    {
        return None;
    }

    let user_id = props
        .user_id
        .clone()
        .or_else(|| props.api_key_id.clone())
        .unwrap_or_else(|| "api".to_owned());
    let project_id = props.tenant_id.clone().unwrap_or_default();

    if props.is_root || props.is_master_admin {
        let can_write = !props.is_read_only_credential;
        return Some(AuthenticatedMember {
            user_id,
            project_id,
            can_run_workflows: can_write,
            can_edit_workflows: can_write,
            can_read_logs: true,
        });
    }

    let (can_edit, can_run, can_read_logs) = if let Some(tp) = props
        .tenant_id
        .as_deref()
        .and_then(|tid| props.user_tenant_access_permission.get(tid))
    {
        let blocked_wide: HashSet<&str> = tp
            .permissions
            .iter()
            .filter(|p| p.is_block_permission && p.label_ids.is_empty())
            .map(|p| p.permission.as_str())
            .collect();
        let allowed: HashSet<&str> = tp
            .permissions
            .iter()
            .filter(|p| !p.is_block_permission && !blocked_wide.contains(p.permission.as_str()))
            .map(|p| p.permission.as_str())
            .collect();
        let has_any = |list: &[&str]| list.iter().any(|p| allowed.contains(*p));
        let edit = !props.is_read_only_credential && has_any(WORKFLOW_EDIT_PERMISSIONS);
        let run =
            !props.is_read_only_credential && (edit || has_any(WORKFLOW_RUN_ONLY_PERMISSIONS));
        let read_logs = has_any(WORKFLOW_READ_LOG_PERMISSIONS);
        (edit, run, read_logs)
    } else {
        (false, false, false)
    };

    Some(AuthenticatedMember {
        user_id,
        project_id,
        can_run_workflows: can_run,
        can_edit_workflows: can_edit,
        can_read_logs,
    })
}

/// The member whose session a request carries, as `UserMiddleware.getUserMiddleware` reads it:
/// checks test `member_tokens` first, then delegates to `state.auth_resolver` (supporting
/// `user-token` cookie, `Authorization: Bearer`, `apikey`, and MCP delegation) when configured.
async fn read_session(
    state: &WorkflowState,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    body: Option<&Value>,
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
    body: Option<&Value>,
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
    body: Option<&Value>,
) -> AuthRequestInput {
    let query_params: HashMap<String, String> = express_query(raw_query)
        .into_iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_owned())))
        .collect();
    AuthRequestInput {
        path_params: HashMap::new(),
        query_params,
        headers: headers.clone(),
        body: body.and_then(Value::as_object).cloned(),
    }
}

/// `CommonAPI.assertAuthenticatedProjectMember`: the member, in the project the request
/// names.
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
    if project_id != member.project_id {
        return Err(not_authorized_for_project());
    }
    Ok(member)
}

/// `ProjectMiddleware.getProjectId`: the first of the query's `tenantid`, the `tenantid`
/// and `projectid` headers and the body's `projectId` that is set. One that is not text
/// is `new ObjectID(value)`'s empty id, which is no project's.
fn requested_project(raw_query: Option<&str>, headers: &HeaderMap, body: &Value) -> Option<String> {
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
    if member.can_run_workflows || member.can_edit_workflows {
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
        .filter(|wf| wf.project_id == member.project_id)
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
/// ServiceUnavailableException 503, anything else 500.
fn error_answer(error: WorkflowError) -> Response {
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
fn run_request(workflow_id: String, data: Value) -> ExecuteWorkflowRequest {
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
/// in `error`, at its status.
fn next_err(error: &DbError) -> Response {
    let wire = route_error_answer(error, None);
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

// ============================================================================
// POST /api/workflow-variable/{id}/refresh-oauth-token [member]
// ============================================================================

/// "Refresh now" for an OAuth 2.0 workflow variable (Node's `WorkflowVariableAPI`): a new
/// access token from its identity provider, whether or not the one it holds has expired.
/// The answer says when the new token expires, and never carries it.
async fn handle_refresh_oauth_token(
    State(state): State<Arc<WorkflowState>>,
    Path(variable_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer(refresh_oauth_token(&state, &variable_id, raw_query.as_deref(), &headers, &body).await)
}

async fn refresh_oauth_token(
    state: &WorkflowState,
    variable_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    // `UserMiddleware.getUserMiddleware`, then `refuseWhileOff(ProductKey.Workflows)`.
    let body = parse_request_body(headers, raw_body, false)?;
    let Some(resolver) = &state.auth_resolver else {
        return Err(next_err(&DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        )));
    };
    let props = resolve_user_middleware(
        resolver.as_ref(),
        &auth_input(raw_query, headers, Some(&body)),
    )
    .await
    .map_err(|refusal| db_error_to_workflow_response(refusal.error))?;
    refuse_while_workflows_off(state).await?;
    assert_project_principal(&props).map_err(|error| next_err(&error))?;
    // `ObjectID` takes any text: a malformed id would reach PostgreSQL as one.
    let id = Uuid::parse_str(variable_id)
        .ok()
        .filter(|_| is_uuid(variable_id))
        .ok_or_else(|| {
            next_err(&DbError::BadData(
                crate::oauth2_token::VARIABLE_NOT_FOUND_MESSAGE.to_string(),
            ))
        })?;
    let token = state
        .engine
        .oauth_refresher
        .refresh_now(id, &props)
        .await
        .map_err(|refusal| match refusal {
            RefreshNowRefusal::Refused(error) => next_err(&error),
            // The identity provider's words are what the person has to fix.
            RefreshNowRefusal::NotRefreshed(error) => error_answer(error),
        })?;
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    Ok(Json(json!({
        "oauthAccessTokenExpiresAt": token.expires_at.map(iso),
        "oauthLastRefreshedAt": token.refreshed_at.map(iso),
    }))
    .into_response())
}

/// `CommonAPI.assertAuthenticatedProjectPrincipal`: someone signed in, or an API key, of
/// the project the request names.
fn assert_project_principal(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let Some(project_id) = props.normalized_tenant_id() else {
        return Err(DbError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()));
    };
    let is_someone = props.user_id.is_some() || props.user_type == UserType::Api;
    if !is_someone || props.tenant_access(&project_id).is_none() {
        return Err(DbError::NotAuthorized(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

// ============================================================================
// 1. POST /workflow/update/{workflowId} [cluster-key]
// ============================================================================

async fn handle_update_workflow(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
) -> Response {
    answer(update_workflow(&state, &workflow_id, raw_query.as_deref(), &headers, peer).await)
}

/// `WorkflowAPI.updateWorkflow`: the workflow's schedule is reconciled first, then the
/// answer says what was found: no workflow, no trigger, a trigger that is no component,
/// or `Updated`.
async fn update_workflow(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
) -> Result<Response, Response> {
    verify_cluster_key(state, headers, peer, raw_query).await?;
    let workflow = state
        .store
        .get_workflow(workflow_id)
        .await
        .map_err(error_answer)?;
    let Some(wf) = workflow else {
        state.schedule_reconciler.lock().remove(workflow_id);
        return Ok(update_status("Workflow not found"));
    };

    // Reconcile `schedule` trigger cron (removes stale schedule if workflow is off/archived/changed).
    let active_cron =
        if wf.is_enabled && !wf.is_archived && wf.trigger_id.as_deref() == Some("schedule") {
            wf.trigger_arguments
                .get("schedule")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
    state
        .schedule_reconciler
        .lock()
        .insert(wf.id.clone(), active_cron);

    let Some(trigger_id) = wf.trigger_id.as_deref().filter(|id| !id.is_empty()) else {
        return Ok(update_status("Trigger not found in workflow"));
    };
    if state.engine.registry.get(trigger_id).is_none() {
        return Ok(update_status("Component not found"));
    }
    Ok(update_status("Updated"))
}

/// `{ "status": <status> }`, as the update route answers.
fn update_status(status: &str) -> Response {
    (StatusCode::OK, Json(json!({ "status": status }))).into_response()
}

// ============================================================================
// 2. POST /workflow/manual/run/{workflowId} & /run-again/{workflowLogId}
// ============================================================================

async fn handle_manual_run(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        manual_run(
            &state,
            &workflow_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// A run of a workflow someone starts by hand outside the dashboard's routes - an AI agent
/// over MCP, with an API key or as a person - and what it asks for (`handleTriggerWorkflow`).
#[derive(Debug, Clone, PartialEq)]
pub struct RunByHandAsk {
    /// The workflow.
    pub workflow_id: String,
    /// What its trigger runs with.
    pub data: Value,
    /// Whether the steps that change things only say what they would have done.
    pub is_dry_run: bool,
    /// Whether a step fails on a `{{...}}` reference that resolves to nothing.
    pub fail_on_unresolved_references: bool,
}

/// Starts a run of a workflow by hand as `props` - a person or an API key - in the project
/// their props are for, as Node's MCP tool `trigger_workflow` started one: Run Workflow's own
/// gates (`WorkflowRunAccess.assertMayRunWorkflow`: the permission, the workflow's project,
/// what it runs as, its labels and owned scope), the record a record trigger is named by
/// looked up as them (`resolveRunRecordValues`), then the run queued
/// (`QueueWorkflow.addWorkflowToQueue`). A person's run is theirs, which lets a workflow that
/// is off run as a test run; an API key's names nobody, so an off workflow is refused, as Node
/// refused it. Unlike the routes, an API key may start one, as Node's tool let it.
pub async fn start_run_by_hand(
    store: &dyn WorkflowStore,
    queue: &dyn WorkflowQueue,
    props: &InteractionProps,
    ask: RunByHandAsk,
) -> Result<(), WorkflowError> {
    let member = member_from_interaction_props(props)
        .filter(|member| !member.project_id.is_empty())
        .ok_or_else(|| WorkflowError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.into()))?;
    // `assertHoldsAnyOf(WORKFLOW_RUN_PERMISSIONS)`, before anything is read.
    if !(member.can_run_workflows || member.can_edit_workflows) {
        return Err(WorkflowError::NotAuthorized(
            WORKFLOW_RUN_REFUSED_MESSAGE.into(),
        ));
    }
    // `assertInProject`: one of another project and one that does not exist are refused alike.
    let wf = store
        .get_workflow(&ask.workflow_id)
        .await?
        .filter(|wf| wf.project_id == member.project_id)
        .ok_or_else(|| WorkflowError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.into()))?;
    let access = RunByHand {
        props,
        may_edit: member.can_edit_workflows,
        may_run_only: member.can_run_workflows,
        run_only_permissions: WORKFLOW_RUN_ONLY_PERMISSIONS,
        one_step: false,
        refusal: WORKFLOW_RUN_REFUSED_MESSAGE,
    };
    store.assert_may_run_by_hand(&wf, &access).await?;
    let data = resolve_run_record_values(store, &wf, &member.project_id, props, ask.data).await?;
    let started_by_user_id = props.user_id.clone();
    let run = ExecuteWorkflowRequest {
        is_test_run: !wf.is_enabled && started_by_user_id.is_some(),
        started_by_user_id,
        is_dry_run: ask.is_dry_run,
        fail_on_unresolved_references: ask.fail_on_unresolved_references,
        ..run_request(wf.id, data)
    };
    crate::engine::enqueue_workflow_run(store, queue, run, None)
        .await
        .map(|_| ())
}

/// `ManualAPI.manuallyRunWorkflow`.
async fn manual_run(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, true).await?;
    let member = assert_project_member(&request, raw_query, headers)?;
    assert_may_run(&member)?;
    let wf = workflow_in_project(state, &member, workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, false).await?;
    // `(req.body?.data as JSONObject) || {}`; a dry run, and failing on a reference that
    // resolves to nothing, only when asked for with `true`.
    let data = request
        .body
        .get("data")
        .filter(|data| crate::js::is_truthy(data))
        .cloned()
        .unwrap_or(json!({}));
    // A record trigger runs with a record, which a person may name by its number - INC-8 -
    // rather than its ID: it is looked up in this project, with their own permissions, before
    // the run is queued (`resolveRunRecordValues`).
    let data = resolve_run_record_values(
        state.store.as_ref(),
        &wf,
        &member.project_id,
        &looked_up_as(&request, &member),
        data,
    )
    .await
    .map_err(error_answer)?;
    let run = ExecuteWorkflowRequest {
        is_dry_run: is_dry_run_asked(&request.body),
        fail_on_unresolved_references: is_fail_on_unresolved_references_asked(&request.body),
        ..member_run(wf, member, data)?
    };
    enqueue_run(state, run).await?;
    Ok(scheduled())
}

/// `req.body?.isDryRun === true`.
fn is_dry_run_asked(body: &Value) -> bool {
    body.get("isDryRun") == Some(&Value::Bool(true))
}

/// `req.body?.failOnUnresolvedReferences === true`.
fn is_fail_on_unresolved_references_asked(body: &Value) -> bool {
    body.get("failOnUnresolvedReferences") == Some(&Value::Bool(true))
}

/// `WORKFLOW_RUN_CANNOT_RUN_AGAIN_MESSAGE` (Common/Types/Workflow/WorkflowRunAgain.ts).
const WORKFLOW_RUN_CANNOT_RUN_AGAIN_MESSAGE: &str = "This run cannot be run again, because what it started with was not kept. A test of one step, a run that started with too much to keep, and a run from before OneUptime kept these are not kept.";

/// A run `member` starts of `wf` with `data`, past the gates of
/// `QueueWorkflow.addWorkflowToQueue`: an archived workflow does not run, and one that is
/// off runs as a test run - off pauses its trigger, not a person testing it.
fn member_run(
    wf: WorkflowDefinition,
    member: AuthenticatedMember,
    data: Value,
) -> Result<ExecuteWorkflowRequest, Response> {
    if wf.is_archived {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE,
        ));
    }
    Ok(ExecuteWorkflowRequest {
        is_test_run: !wf.is_enabled,
        started_by_user_id: Some(member.user_id),
        ..run_request(wf.id, data)
    })
}

async fn handle_manual_run_again(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_log_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        run_again(
            &state,
            &workflow_log_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// `ManualAPI.runAgain`: the run's project first, so a run of another project and one that
/// does not exist are refused alike; then whether the member may run its workflow.
async fn run_again(
    state: &WorkflowState,
    workflow_log_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, true).await?;
    let member = assert_project_member(&request, raw_query, headers)?;
    let run = state
        .store
        .get_log(workflow_log_id)
        .await
        .map_err(error_answer)?
        .filter(|run| run.project_id == member.project_id)
        .ok_or_else(not_authorized_for_project)?;
    assert_may_run(&member)?;
    let wf = workflow_in_project(state, &member, &run.workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, false).await?;
    // readTriggerValues: what a run started with is kept as an object, or not at all.
    // (Node also refuses a run with no workflow, which a run here cannot be.)
    if !run.trigger_values.is_object() {
        return Err(json_err(
            StatusCode::BAD_REQUEST,
            WORKFLOW_RUN_CANNOT_RUN_AGAIN_MESSAGE,
        ));
    }
    enqueue_run(state, member_run(wf, member, run.trigger_values)?).await?;
    Ok(scheduled())
}

// ============================================================================
// 3. POST /workflow/run-step/{workflowId}, /step-samples, /run-records, GET /model-schema
// ============================================================================

async fn handle_run_step(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        run_step(
            &state,
            &workflow_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// `RunStepAPI.runSingleStep`: the step is checked before the member.
async fn run_step(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, true).await?;
    let Some(component_id) = request
        .body
        .get("componentId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return Err(json_err(StatusCode::BAD_REQUEST, "componentId is required"));
    };
    let member = assert_project_member(&request, raw_query, headers)?;
    if !member.can_edit_workflows {
        return Err(json_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            WORKFLOW_STEP_RUN_REFUSED_MESSAGE,
        ));
    }
    let wf = workflow_in_project(state, &member, workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, true).await?;
    let pinned_step_outputs = parse_pinned_step_outputs(request.body.get("pinnedStepOutputs"))?;
    let step = ExecuteWorkflowRequest {
        is_dry_run: is_dry_run_asked(&request.body),
        fail_on_unresolved_references: is_fail_on_unresolved_references_asked(&request.body),
        run_only_component_id: Some(component_id.to_string()),
        pinned_step_outputs,
        ..member_run(wf, member, json!({}))?
    };
    enqueue_run(state, step).await?;
    Ok(scheduled())
}

/// The most upstream steps a run of one step may pin (`parsePinnedStepOutputs`).
const MAX_PINNED_STEPS: usize = 50;

/// The longest the pinned outputs may be as JSON, in UTF-16 units.
const MAX_PINNED_STEP_OUTPUTS_LENGTH: usize = 100 * 1024;

/// The longest step id a pinned output may be keyed by.
const MAX_STEP_ID_LENGTH: usize = 200;

/// `RunStepAPI.parsePinnedStepOutputs`: the upstream steps' outputs a run of one step starts
/// from, keyed by step id (trimmed), each an object - or `{ "returnValues": {...} }`, which
/// is unwrapped - at most [`MAX_PINNED_STEPS`] of them and shorter than 100 KB as JSON.
fn parse_pinned_step_outputs(value: Option<&Value>) -> Result<BTreeMap<String, Value>, Response> {
    let raw = match value {
        None | Some(Value::Null) => return Ok(BTreeMap::new()),
        Some(Value::Object(raw)) => raw,
        Some(_) => return Err(bad_request(
            "Pinned step outputs must be a JSON object mapping step IDs to their return values.",
        )),
    };
    if raw.len() > MAX_PINNED_STEPS {
        return Err(bad_request(
            "Pinned step outputs can include at most 50 upstream steps.",
        ));
    }
    let serialized = crate::js::json_stringify(&Value::Object(raw.clone()));
    if crate::js::utf16_len(&serialized) > MAX_PINNED_STEP_OUTPUTS_LENGTH {
        return Err(bad_request(
            "Pinned step outputs must be smaller than 100\u{a0}KB.",
        ));
    }
    let mut normalized = BTreeMap::new();
    for (step_id, entry) in raw {
        let step_id = crate::js::js_trim(step_id);
        if step_id.is_empty() || crate::js::utf16_len(step_id) > MAX_STEP_ID_LENGTH {
            return Err(bad_request(
                "Each key in pinnedStepOutputs must be a valid step ID.",
            ));
        }
        let Some(entry) = entry.as_object() else {
            return Err(bad_request(&format!(
                "Pinned output for step \"{step_id}\" must be a JSON object."
            )));
        };
        let output = match entry.get("returnValues") {
            Some(Value::Object(return_values)) if entry.len() == 1 => return_values,
            _ => entry,
        };
        normalized.insert(step_id.to_string(), Value::Object(output.clone()));
    }
    Ok(normalized)
}

fn bad_request(sentence: &str) -> Response {
    json_err(StatusCode::BAD_REQUEST, sentence)
}

async fn handle_step_samples(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        step_samples(
            &state,
            &workflow_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// `StepSamplesAPI.getStepSamples`, which is not behind the product switch.
async fn step_samples(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, false).await?;
    validate_uuid(workflow_id)?;
    let wanted = parse_component_ids(request.body.get("componentIds"))?;
    let member = assert_project_member(&request, raw_query, headers)?;
    if !member.can_read_logs {
        return Err(json_err(
            StatusCode::UNPROCESSABLE_ENTITY,
            STEP_SAMPLES_READ_REFUSED_MESSAGE,
        ));
    }
    let wf = workflow_in_project(state, &member, workflow_id).await?;
    let logs = state
        .store
        .list_logs_for_workflow(&wf.id, 10)
        .await
        .map_err(error_answer)?;

    let mut samples: BTreeMap<String, Value> = BTreeMap::new();
    for log in &logs {
        for entry in &log.step_trace {
            if !wanted.is_empty() && !wanted.contains(&entry.node_id) {
                continue;
            }
            samples
                .entry(entry.node_id.clone())
                .or_insert_with(|| redact_preview_secret_keys(&entry.return_values));
        }
    }

    Ok((StatusCode::OK, Json(json!({ "samples": samples }))).into_response())
}

/// `ObjectID.validateUUID`: an id that is no UUID is refused, quoting at most 80 of its
/// UTF-16 units (`refusedValue`).
fn validate_uuid(id: &str) -> Result<(), Response> {
    if is_uuid(id) {
        return Ok(());
    }
    Err(bad_request(&format!(
        "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
        refused_value(id)
    )))
}

/// `ObjectID.isValidUUID`: 8-4-4-4-12 hex digits, in either case.
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The most of a refused value a refusal quotes (`MAX_REFUSED_VALUE_LENGTH`).
const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// `refusedValue`: `text` when it is at most [`MAX_REFUSED_VALUE_LENGTH`] UTF-16 units,
/// else that many (one fewer rather than half a surrogate pair) and `…`.
fn refused_value(text: &str) -> String {
    if crate::js::utf16_len(text) <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let kept: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    format!("{kept}\u{2026}")
}

/// The most steps one request for step samples names (`STEP_SAMPLES_MAX_COMPONENT_IDS`).
const STEP_SAMPLES_MAX_COMPONENT_IDS: usize = 200;

/// `StepSamplesAPI.parseComponentIds`: the steps asked for, each named once, in order.
fn parse_component_ids(value: Option<&Value>) -> Result<Vec<String>, Response> {
    const NOT_A_LIST: &str = "componentIds must be a list of step IDs.";
    let ids = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(ids)) => ids,
        Some(_) => return Err(bad_request(NOT_A_LIST)),
    };
    if ids.len() > STEP_SAMPLES_MAX_COMPONENT_IDS {
        return Err(bad_request("componentIds can name at most 200 steps."));
    }
    let mut wanted: Vec<String> = Vec::new();
    for id in ids {
        let Some(id) = id.as_str().filter(|id| {
            !crate::js::js_trim(id).is_empty() && crate::js::utf16_len(id) <= MAX_STEP_ID_LENGTH
        }) else {
            return Err(bad_request(NOT_A_LIST));
        };
        if !wanted.iter().any(|seen| seen == id) {
            wanted.push(id.to_string());
        }
    }
    Ok(wanted)
}

/// `RunRecordsAPI.parseSearch`.
fn parse_search(value: Option<&Value>) -> Result<String, Response> {
    let search = match value {
        None | Some(Value::Null) => return Ok(String::new()),
        Some(Value::String(search)) => search,
        Some(_) => return Err(bad_request("search must be text.")),
    };
    if crate::js::utf16_len(search) > RUN_RECORD_SEARCH_MAX_LENGTH {
        return Err(bad_request(SEARCH_TOO_LONG_MESSAGE));
    }
    Ok(search.clone())
}

fn redact_preview_secret_keys(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if lower.contains("secret")
                    || lower.contains("token")
                    || lower.contains("password")
                    || lower.contains("authorization")
                {
                    out.insert(
                        k.clone(),
                        Value::String(WORKFLOW_LOG_REDACTED_VALUE.to_string()),
                    );
                } else {
                    out.insert(k.clone(), redact_preview_secret_keys(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(redact_preview_secret_keys).collect()),
        other => other.clone(),
    }
}

async fn handle_run_records(
    State(state): State<Arc<WorkflowState>>,
    Path(workflow_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(
        run_records(
            &state,
            &workflow_id,
            raw_query.as_deref(),
            &headers,
            &raw_body,
        )
        .await,
    )
}

/// `RunRecordsAPI.searchRunRecords`: the records Run Workflow can run a workflow with, for
/// people who may run it - Run Workflow's own gate - read with their own permissions, in the
/// workflow's project, never a private incident, alert or episode (`RunRecordSearch.search`).
async fn run_records(
    state: &WorkflowState,
    workflow_id: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let request = member_request(state, raw_query, headers, raw_body, true).await?;
    validate_uuid(workflow_id)?;
    let search = parse_search(request.body.get("search"))?;
    let member = assert_project_member(&request, raw_query, headers)?;
    assert_may_run(&member)?;
    let wf = workflow_in_project(state, &member, workflow_id).await?;
    assert_may_run_by_hand(state, &request, &member, &wf, false).await?;

    let Some((table, _)) = wf.trigger_id.as_deref().and_then(record_trigger) else {
        return Err(bad_request(NOT_A_RECORD_TRIGGER_MESSAGE));
    };
    let records = search_run_records(
        state.store.as_ref(),
        table,
        &member.project_id,
        &looked_up_as(&request, &member),
        &search,
    )
    .await
    .map_err(|error| error_answer(as_cannot_read(table, error)))?;
    Ok((StatusCode::OK, Json(json!({ "records": records }))).into_response())
}

/// Who a run's record is looked up as: the caller, as the session's resolver read them. A
/// member a test signs in by token was read by none, and holds no permission to read with.
fn looked_up_as(request: &MemberRequest, member: &AuthenticatedMember) -> InteractionProps {
    request.props.clone().unwrap_or_else(|| InteractionProps {
        tenant_id: Some(member.project_id.clone()),
        ..InteractionProps::default()
    })
}

/// The record trigger events, the combined one first so its suffix is not read as
/// `on-update`'s.
const RECORD_TRIGGER_EVENTS: [&str; 4] =
    ["on-create-or-update", "on-create", "on-update", "on-delete"];

/// The table and event of a record trigger (`getRunRecordTrigger`): `<table>-<event>`, for
/// a table whose `enableWorkflowOn` gives it that trigger.
pub(crate) fn record_trigger(
    trigger_id: &str,
) -> Option<(&'static PgTableDescriptor, &'static str)> {
    RECORD_TRIGGER_EVENTS.into_iter().find_map(|event| {
        let model_id = trigger_id.strip_suffix(event)?.strip_suffix('-')?;
        let table = find_model_table(model_id, event)?;
        Some((table, event))
    })
}

/// The table whose name in dashes is `model_id`, if it has the trigger `event`.
fn find_model_table(model_id: &str, event: &str) -> Option<&'static PgTableDescriptor> {
    pg_tables().iter().find(|table| {
        pascal_case_to_dashes(table.table_name) == model_id && has_workflow_trigger(table, event)
    })
}

/// Whether `table`'s `enableWorkflowOn` gives it the trigger for `event`: on-create-or-update
/// takes both create and update (`hasCreateOrUpdateTrigger`).
fn has_workflow_trigger(table: &PgTableDescriptor, event: &str) -> bool {
    match event {
        "on-create" => table.workflow_create,
        "on-update" => table.workflow_update,
        "on-delete" => table.workflow_delete,
        _ => table.workflow_create && table.workflow_update,
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelSchemaColumnDto {
    id: &'static str,
    sql_type: &'static str,
    column_type: Option<&'static str>,
    required: bool,
    nullable: bool,
    is_tenant_column: bool,
    is_system_column: bool,
    can_create: bool,
    can_update: bool,
    can_read: bool,
}

async fn handle_model_schema(
    State(state): State<Arc<WorkflowState>>,
    Path(table_name): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
) -> Response {
    answer(model_schema(&state, &table_name, raw_query.as_deref(), &headers).await)
}

/// `ModelSchemaAPI.getModelSchema`, behind getUserMiddleware only: no member is needed,
/// but a token that is no session's is refused.
///
/// Not ported: Node's column descriptors (`describeColumns`) - titles, descriptions,
/// relations and their columns, linked records, defaults and examples, sorted by title -
/// which ou-schema-ir does not hold. These are the columns as ou-schema-ir describes them,
/// chosen by Node's access rule.
async fn model_schema(
    state: &WorkflowState,
    table_name: &str,
    raw_query: Option<&str>,
    headers: &HeaderMap,
) -> Result<Response, Response> {
    read_session(state, raw_query, headers, None).await?;
    let Some(table) = find_pg_table(table_name) else {
        return Err(bad_request(&format!(
            "No model found for tableName: {table_name}"
        )));
    };
    // parseAccess: write only when the query says exactly that.
    let access = if express_query(raw_query).get("access") == Some(&json!("write")) {
        "write"
    } else {
        "read"
    };
    let columns: Vec<ModelSchemaColumnDto> = table
        .columns()
        .iter()
        .filter(|column| has_column_access(column, access))
        .map(|c| ModelSchemaColumnDto {
            id: c.name,
            sql_type: c.sql_type,
            column_type: c.column_type,
            required: c.required,
            nullable: c.nullable,
            is_tenant_column: table.tenant_column == Some(c.name),
            is_system_column: matches!(
                c.name,
                "_id" | "createdAt" | "updatedAt" | "deletedAt" | "version" | "createdByUserId"
            ) || c.computed,
            can_create: !c.create_permissions().is_empty(),
            can_update: !c.update_permissions().is_empty(),
            can_read: !c.read_permissions().is_empty(),
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "tableName": table.table_name,
            "access": access,
            "columns": columns
        })),
    )
        .into_response())
}

/// `hasAccess`: write is a create or update permission; read is a read permission held by
/// someone other than the current user alone.
fn has_column_access(column: &PgColumnDescriptor, access: &str) -> bool {
    if access == "write" {
        return !column.create_permissions().is_empty() || !column.update_permissions().is_empty();
    }
    let readers = column.read_permissions();
    !readers.is_empty() && !readers.iter().all(|reader| *reader == "CurrentUser")
}

// ============================================================================
// 4. GET|POST|OPTIONS /workflow/trigger/{secretkey} [Public, 50 MiB, 5 Handshakes]
// ============================================================================

/// Recognized verification handshake response (`WebhookVerification.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookHandshakeAnswer {
    /// JSON response body (Event Grid, Slack, Okta).
    Json(Value),
    /// Plain text response body (Microsoft Graph).
    Text(String),
    /// Empty body with CloudEvents response headers (`OPTIONS`).
    CloudEvents {
        /// Echoed validated origin hostname.
        allowed_origin: String,
    },
}

/// Recognizes all 5 webhook verification handshakes (Azure Event Grid, Slack,
/// Microsoft Graph, Okta, and CloudEvents `OPTIONS`) with strict token/hostname validation,
/// as Node's `WebhookVerification.recognize` does: `query` is the request's query as
/// [`express_query`] reads it, and `body` its body as the parsers left it.
pub fn recognize_webhook_handshake(
    method: &Method,
    headers: &HeaderMap,
    query: &Map<String, Value>,
    body: &Value,
) -> Option<WebhookHandshakeAnswer> {
    match *method {
        Method::POST => event_grid_validation(headers, body)
            .or_else(|| slack_url_verification(body))
            .or_else(|| graph_validation(query, body)),
        Method::GET => {
            // 4. Okta event hook verification
            let challenge = node_header_text(headers, "x-okta-verification-challenge")?;
            is_opaque_verification_token(&challenge)
                .then(|| WebhookHandshakeAnswer::Json(json!({ "verification": challenge })))
        }
        Method::OPTIONS => {
            // 5. CloudEvents webhook abuse protection (must NOT be a CORS preflight)
            let preflight = node_header_text(headers, "access-control-request-method").is_some();
            let origin =
                node_header_text(headers, "webhook-request-origin").filter(|_| !preflight)?;
            is_valid_hostname(&origin).then_some(WebhookHandshakeAnswer::CloudEvents {
                allowed_origin: origin,
            })
        }
        _ => None,
    }
}

/// Azure Event Grid's SubscriptionValidation (the first handshake): one event, carrying its
/// validation code.
fn event_grid_validation(headers: &HeaderMap, body: &Value) -> Option<WebhookHandshakeAnswer> {
    let kind = node_header_text(headers, "aeg-event-type")?;
    let [event] = body.as_array()?.as_slice() else {
        return None;
    };
    let is_validation = kind == "SubscriptionValidation"
        && event.get("eventType").and_then(Value::as_str)
            == Some("Microsoft.EventGrid.SubscriptionValidationEvent");
    let code = event
        .get("data")?
        .get("validationCode")?
        .as_str()
        .filter(|_| is_validation)?;
    is_opaque_verification_token(code)
        .then(|| WebhookHandshakeAnswer::Json(json!({ "validationResponse": code })))
}

/// The Slack Events API's url_verification (the second handshake).
fn slack_url_verification(body: &Value) -> Option<WebhookHandshakeAnswer> {
    let challenge = body.get("challenge")?.as_str()?;
    let is_verification = body.get("type").and_then(Value::as_str) == Some("url_verification");
    (is_verification && is_opaque_verification_token(challenge))
        .then(|| WebhookHandshakeAnswer::Json(json!({ "challenge": challenge })))
}

/// Microsoft Graph's `?validationToken=...` (the third handshake), with a body the parsers
/// left empty. One value: a repeated parameter is read as a list, and is no token.
fn graph_validation(query: &Map<String, Value>, body: &Value) -> Option<WebhookHandshakeAnswer> {
    let token = query.get("validationToken")?.as_str()?;
    (is_empty_parsed_body(body) && is_text_verification_token(token))
        .then(|| WebhookHandshakeAnswer::Text(token.to_string()))
}

fn is_opaque_verification_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_VERIFICATION_TOKEN_LENGTH
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
        })
}

fn is_text_verification_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_VERIFICATION_TOKEN_LENGTH
        && s.trim() == s
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b' ' | b'.'
                        | b'_'
                        | b'~'
                        | b'+'
                        | b'/'
                        | b'='
                        | b':'
                        | b';'
                        | b','
                        | b'('
                        | b')'
                        | b'@'
                        | b'!'
                        | b'?'
                        | b'#'
                        | b'*'
                        | b'$'
                        | b'%'
                        | b'['
                        | b']'
                        | b'{'
                        | b'}'
                        | b'|'
                        | b'^'
                        | b'-'
                )
        })
}

fn is_valid_hostname(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_VERIFICATION_ORIGIN_LENGTH {
        return false;
    }
    s.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

/// Whether a parsed body has nothing in it, as Node's `WebhookVerification.isEmpty` asks:
/// none, empty text, or an object without a field.
fn is_empty_parsed_body(body: &Value) -> bool {
    match body {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

/// qs's `arrayLimit`: a name repeated more often is an object of its values by index.
const QS_ARRAY_LIMIT: usize = 20;

/// qs's `parameterLimit`: the parameters past it are not read.
const QS_PARAMETER_LIMIT: usize = 1000;

/// A request's query as Express 4's `req.query` holds it, which qs parses (qs 6.17,
/// `allowPrototypes: true`): a repeated name is the list of its values, or past
/// [`QS_ARRAY_LIMIT`] an object of them by index; a name with no `=` is `""`; `+` is a
/// space; a part that is no percent-encoded UTF-8 is kept as it came; and the parts past
/// [`QS_PARAMETER_LIMIT`] are not read.
///
/// Not ported: qs's bracket syntax (`a[b]=c`, `a[]=1`), which nests values in objects
/// and lists. Such a name is kept as it is written.
fn express_query(raw: Option<&str>) -> Map<String, Value> {
    qs_parse(raw.unwrap_or_default(), QS_ARRAY_LIMIT)
}

/// qs's `parse` of `text` (see [`express_query`]) with the `arrayLimit` its caller sets.
fn qs_parse(text: &str, array_limit: usize) -> Map<String, Value> {
    let mut query = Map::new();
    for part in text.split('&').take(QS_PARAMETER_LIMIT) {
        // qs splits at the first "]=" when there is one, else at the first "=".
        let split_at = part.find("]=").map(|at| at + 1).or_else(|| part.find('='));
        let (name, value) = match split_at {
            Some(at) => (qs_decode(&part[..at]), qs_decode(&part[at + 1..])),
            None => (qs_decode(part), String::new()),
        };
        if name.is_empty() || name == "__proto__" {
            continue;
        }
        let combined = match query.remove(&name) {
            None => Value::String(value),
            Some(Value::Object(mut by_index)) => {
                by_index.insert(by_index.len().to_string(), Value::String(value));
                Value::Object(by_index)
            }
            Some(Value::Array(mut values)) => {
                values.push(Value::String(value));
                if values.len() > array_limit {
                    let by_index = values
                        .into_iter()
                        .enumerate()
                        .map(|(index, value)| (index.to_string(), value));
                    Value::Object(by_index.collect())
                } else {
                    Value::Array(values)
                }
            }
            Some(first) => Value::Array(vec![first, Value::String(value)]),
        };
        query.insert(name, combined);
    }
    query
}

/// qs's decoder: `+` as a space, then `decodeURIComponent`, or the text as it was when
/// that throws.
fn qs_decode(text: &str) -> String {
    let spaced = text.replace('+', " ");
    decode_uri_component(&spaced).unwrap_or(spaced)
}

/// `decodeURIComponent`: nothing when it throws - a `%` not followed by two hex digits,
/// or escapes that are no UTF-8.
fn decode_uri_component(text: &str) -> Option<String> {
    let raw = text.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut at = 0;
    while at < raw.len() {
        if raw[at] != b'%' {
            bytes.push(raw[at]);
            at += 1;
            continue;
        }
        let hex = std::str::from_utf8(raw.get(at + 1..at + 3)?).ok()?;
        bytes.push(u8::from_str_radix(hex, 16).ok()?);
        at += 3;
    }
    String::from_utf8(bytes).ok()
}

/// StartServer's answer to JSON that does not parse, or whose top level is no object or
/// list (`REQUEST_BODY_REFUSAL_MESSAGES.invalidJson`, Server/Utils/RequestBodyRefusal.ts).
const INVALID_JSON_BODY_MESSAGE: &str = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";

/// StartServer's answer to a form with more fields than its parser reads
/// (`REQUEST_BODY_REFUSAL_MESSAGES.tooManyFields`).
const TOO_MANY_FORM_FIELDS_MESSAGE: &str = "The form sent has more fields than OneUptime reads in one request, so this did not finish. Send fewer fields at once, or send the body as JSON.";

/// A body a parser refused, answered as StartServer's error handler answers one: its
/// status and `{ "error": <sentence> }`.
fn body_refusal(status: StatusCode, sentence: &str) -> Response {
    (status, Json(json!({ "error": sentence }))).into_response()
}

/// The request's media type: its `Content-Type` without parameters, lower-cased.
fn media_type(headers: &HeaderMap) -> String {
    let content_type = node_header_text(headers, "content-type").unwrap_or_default();
    let media_type = content_type.split(';').next().unwrap_or_default();
    media_type.trim().to_ascii_lowercase()
}

/// A request body as Node's parsers leave `req.body`: body-parser's strict JSON for
/// `application/json`, its qs-parsed object for a form, and `{}` for any other type - or,
/// where `reads_text` (the Webhook trigger's `WebhookRequestBody`), the JSON or else the
/// text of a `text/plain` or `application/*+json` body.
///
/// Not ported: body-parser's charsets other than UTF-8 (read here as UTF-8), and the
/// JSON value counts of `RequestBodyJson`, past which Node refuses JSON or keeps it as text.
fn parse_request_body(
    headers: &HeaderMap,
    raw: &[u8],
    reads_text: bool,
) -> Result<Value, Response> {
    let media_type = media_type(headers);
    let text = String::from_utf8_lossy(raw);
    if media_type == "application/json" {
        return strict_json_body(&text);
    }
    if media_type == "application/x-www-form-urlencoded" {
        return form_body(&text);
    }
    let is_text = media_type == "text/plain"
        || (media_type.starts_with("application/") && media_type.ends_with("+json"));
    if reads_text && is_text {
        return Ok(webhook_text_body(&text));
    }
    Ok(json!({}))
}

/// body-parser's JSON in its strict mode: an empty body is `{}`, and anything but an
/// object or a list at the top level is refused, as JSON that does not parse is.
fn strict_json_body(text: &str) -> Result<Value, Response> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() || value.is_array() => Ok(value),
        _ => Err(body_refusal(
            StatusCode::BAD_REQUEST,
            INVALID_JSON_BODY_MESSAGE,
        )),
    }
}

/// body-parser 1.20's extended form parser: refused past [`QS_PARAMETER_LIMIT`]
/// parameters, and otherwise qs with an `arrayLimit` of the parameter count (at least
/// 100), which no repeated name passes.
fn form_body(text: &str) -> Result<Value, Response> {
    let parameters = text.matches('&').count() + 1;
    if parameters > QS_PARAMETER_LIMIT {
        return Err(body_refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            TOO_MANY_FORM_FIELDS_MESSAGE,
        ));
    }
    Ok(Value::Object(qs_parse(text, parameters.max(100))))
}

/// `WebhookRequestBody.fromText`: the text without its byte order mark, `{}` when blank,
/// and the JSON it holds when that is an object or a list (how Amazon SNS posts JSON as
/// text/plain), else the text as it is.
fn webhook_text_body(text: &str) -> Value {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if crate::js::js_trim(text).is_empty() {
        return json!({});
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) if value.is_object() || value.is_array() => value,
        _ => Value::String(text.to_string()),
    }
}

async fn handle_public_webhook_trigger(
    State(state): State<Arc<WorkflowState>>,
    Path(secretkey): Path<String>,
    method: Method,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
    raw_body: Bytes,
) -> Response {
    // The route never matches an empty key, and a key of spaces is looked up as
    // Node's `!secretKey` check lets it be: no workflow has it.
    let wf = match state.store.find_workflow_by_webhook_key(&secretkey).await {
        Ok(Some(w)) => w,
        Ok(None) => {
            return json_err(
                StatusCode::BAD_REQUEST,
                "Workflow not found for the provided secret key.",
            );
        }
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };

    // Refuse signed-webhook triggers (such as Huntress) on the unsigned webhook route!
    if wf
        .trigger_id
        .as_deref()
        .is_some_and(|tid| SIGNED_WEBHOOK_TRIGGER_IDS.contains(&tid))
    {
        return json_err(StatusCode::BAD_REQUEST, SIGNED_WEBHOOK_WORKFLOW_MESSAGE);
    }

    let parsed_body = match parse_request_body(&headers, &raw_body, true) {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };

    let query = express_query(raw_query.as_deref());
    if let Some(handshake) = recognize_webhook_handshake(&method, &headers, &query, &parsed_body) {
        if wf.is_archived {
            return json_err(
                StatusCode::BAD_REQUEST,
                WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE,
            );
        }
        if !wf.is_enabled {
            return json_err(StatusCode::BAD_REQUEST, WORKFLOW_TURNED_OFF_MESSAGE);
        }
        return build_handshake_response(handshake);
    }

    // Plain OPTIONS that is not CloudEvents validation starts nothing.
    if method == Method::OPTIONS {
        return StatusCode::OK.into_response();
    }

    if wf.is_archived {
        return json_err(
            StatusCode::BAD_REQUEST,
            WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE,
        );
    }
    if !wf.is_enabled {
        return json_err(StatusCode::BAD_REQUEST, WORKFLOW_TURNED_OFF_MESSAGE);
    }

    // CRITICAL SECURITY INVARIANT: strip cluster-key headers before passing into workflow data!
    let safe_headers = strip_cluster_key_headers(&headers);
    let return_values = json!({
        "request-headers": safe_headers,
        "request-params": query,
        "request-body": parsed_body
    });

    if let Err(e) = crate::engine::enqueue_workflow_run(
        state.store.as_ref(),
        state.queue.as_ref(),
        ExecuteWorkflowRequest {
            workflow_id: wf.id,
            workflow_log_id: None,
            data: return_values,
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
        },
        None,
    )
    .await
    {
        return error_answer(e);
    }

    (StatusCode::OK, Json(json!({ "status": "Scheduled" }))).into_response()
}

fn build_handshake_response(answer: WebhookHandshakeAnswer) -> Response {
    let mut resp = match answer {
        WebhookHandshakeAnswer::Json(v) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            v.to_string(),
        )
            .into_response(),
        WebhookHandshakeAnswer::Text(t) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            t,
        )
            .into_response(),
        WebhookHandshakeAnswer::CloudEvents { allowed_origin } => {
            let mut r = StatusCode::OK.into_response();
            let origin = HeaderValue::from_str(&allowed_origin).ok();
            r.headers_mut().extend(
                origin.map(|origin| (HeaderName::from_static("webhook-allowed-origin"), origin)),
            );
            r.headers_mut()
                .insert("webhook-allowed-rate", HeaderValue::from_static("*"));
            r.headers_mut().insert(
                header::ALLOW,
                HeaderValue::from_static("GET, POST, OPTIONS"),
            );
            r
        }
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp
}

// ============================================================================
// 5. POST /workflow/huntress-webhook/{secretkey} & /api/huntress/webhook/{secretkey}
// ============================================================================

/// Node's answer when no Huntress workflow has the address (`HUNTRESS_NO_WORKFLOW_MESSAGE`).
const HUNTRESS_NO_WORKFLOW_MESSAGE: &str = "No Huntress workflow has this address.";

/// `HUNTRESS_NO_SIGNING_SECRET_MESSAGE` (Server/Utils/Huntress/HuntressWebhookHandler.ts).
const HUNTRESS_NO_SIGNING_SECRET_MESSAGE: &str = "A request arrived but was refused, because no signing secret is saved for this workflow yet. In Huntress, open the endpoint's menu (\u{22ef}), choose View Signing Secret, and save it in the workflow's Huntress trigger. Huntress sends the refused request again.";

/// `HUNTRESS_WORKFLOW_OFF_MESSAGE`.
const HUNTRESS_WORKFLOW_OFF_MESSAGE: &str = "A request arrived while this workflow is off, so it started nothing. Turn the workflow on: Huntress sends the request again.";

/// `HUNTRESS_NO_BODY_MESSAGE`.
const HUNTRESS_NO_BODY_MESSAGE: &str =
    "The request has no JSON body. Huntress sends every event as JSON.";

/// `HUNTRESS_BODY_TOO_LARGE_MESSAGE`.
const HUNTRESS_BODY_TOO_LARGE_MESSAGE: &str =
    "The request body is larger than any Huntress event, so it was refused.";

/// `HUNTRESS_INVALID_JSON_MESSAGE`.
const HUNTRESS_INVALID_JSON_MESSAGE: &str = "The request body is not valid JSON.";

/// `HUNTRESS_NOT_AN_INCIDENT_REPORT_MESSAGE`.
const HUNTRESS_NOT_AN_INCIDENT_REPORT_MESSAGE: &str =
    "Received. Only incident report events start this workflow, so this event changes nothing.";

/// `HUNTRESS_ORGANIZATION_NOT_WATCHED_MESSAGE`.
const HUNTRESS_ORGANIZATION_NOT_WATCHED_MESSAGE: &str = "Received. The report's organization is not in this workflow's Only These Organizations, so it started nothing.";

/// `HUNTRESS_DUPLICATE_MESSAGE`.
const HUNTRESS_DUPLICATE_MESSAGE: &str =
    "Received before. This event already started the workflow, so it starts nothing more.";

/// `getHuntressUnavailableMessage()`: why an event is refused while the deliveries
/// already seen cannot be checked. Node says it in the installation's own name when it
/// goes by another; this API says OneUptime, as all its sentences do.
const HUNTRESS_UNAVAILABLE_MESSAGE: &str =
    "OneUptime cannot take Huntress events right now. Huntress sends this one again.";

/// Where a delivery that started a run is remembered, under its workflow and its id
/// (`HUNTRESS_DELIVERY_CACHE_NAMESPACE`): `<namespace>-<workflow id>:<svix-id>`, the key
/// Node's GlobalCache keeps it under.
const HUNTRESS_DELIVERY_CACHE_NAMESPACE: &str = "huntress-workflow-delivery";

/// How long a delivery is remembered (`HUNTRESS_DELIVERY_REMEMBERED_FOR_SECONDS`): longer
/// than Svix sends one again, and than Huntress keeps one to send by hand.
const HUNTRESS_DELIVERY_REMEMBERED_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// `HUNTRESS_NOT_STARTED_MESSAGE`: a run that could not be queued for a reason Node does
/// not put in words.
const HUNTRESS_NOT_STARTED_MESSAGE: &str =
    "The workflow could not be started. Huntress sends the event again.";

/// The longest secret key Node looks a Huntress workflow up by (`MAX_KEY_LENGTH`).
const HUNTRESS_MAX_KEY_LENGTH: usize = 500;

/// Node's `HuntressWebhookHandler.handle`, for both Huntress addresses: the verified event
/// read as Node reads it, an event that is no incident report, or one from an
/// organization the trigger leaves out, answered without a run, and each delivery
/// remembered in the shared store so that one sent again starts nothing more.
/// Each request's outcome is recorded on the workflow (`lastWebhookRequestAt`,
/// `lastWebhookError`, `lastWebhookErrorAt`, throttled per 60s for repeated errors),
/// and a blocked project is refused with HTTP 403.
async fn handle_huntress_webhook(
    State(state): State<Arc<WorkflowState>>,
    Path(secretkey): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    // Node's raw body is what StartServer's JSON parser keeps, and only that parser keeps
    // one: it refuses JSON that does not parse before the handler runs.
    let raw_text = String::from_utf8_lossy(&raw_body);
    let raw_text = if media_type(&headers) == "application/json" {
        if let Err(refusal) = strict_json_body(&raw_text) {
            return refusal;
        }
        raw_text
    } else {
        Default::default()
    };

    let secret_key = crate::js::js_trim(&secretkey);
    if secret_key.is_empty() || crate::js::utf16_len(secret_key) > HUNTRESS_MAX_KEY_LENGTH {
        return json_err(StatusCode::NOT_FOUND, HUNTRESS_NO_WORKFLOW_MESSAGE);
    }
    let wf = match state.store.find_workflow_by_webhook_key(secret_key).await {
        Ok(Some(w))
            if !w.is_archived && w.trigger_id.as_deref() == Some("huntress-incident-report") =>
        {
            w
        }
        Ok(_) => return json_err(StatusCode::NOT_FOUND, HUNTRESS_NO_WORKFLOW_MESSAGE),
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };

    let now = Utc::now();

    let Some(signing_secret) = wf
        .webhook_signing_secret
        .as_deref()
        .filter(|s| !s.is_empty())
    else {
        record_huntress_error(&state, &wf.id, HUNTRESS_NO_SIGNING_SECRET_MESSAGE, now).await;
        return json_err(StatusCode::UNAUTHORIZED, HUNTRESS_NO_SIGNING_SECRET_MESSAGE);
    };

    if raw_text.is_empty() {
        record_huntress_error(&state, &wf.id, HUNTRESS_NO_BODY_MESSAGE, now).await;
        return json_err(StatusCode::BAD_REQUEST, HUNTRESS_NO_BODY_MESSAGE);
    }
    if crate::js::utf16_len(&raw_text) > HUNTRESS_MAX_BODY_BYTES {
        record_huntress_error(&state, &wf.id, HUNTRESS_BODY_TOO_LARGE_MESSAGE, now).await;
        return json_err(
            StatusCode::PAYLOAD_TOO_LARGE,
            HUNTRESS_BODY_TOO_LARGE_MESSAGE,
        );
    }

    // The signature is checked over the raw body, before it is parsed.
    let message_id =
        match verify_huntress_signature(signing_secret, &headers, &raw_text, now.timestamp()) {
            Ok(message_id) => message_id,
            Err(sentence) => {
                record_huntress_error(&state, &wf.id, sentence, now).await;
                return json_err(StatusCode::UNAUTHORIZED, sentence);
            }
        };

    // `JSON.parse(rawBody)`, which refuses the byte order mark the parser before it read past.
    let Ok(body) = serde_json::from_str::<Value>(&raw_text) else {
        record_huntress_error(&state, &wf.id, HUNTRESS_INVALID_JSON_MESSAGE, now).await;
        return json_err(StatusCode::BAD_REQUEST, HUNTRESS_INVALID_JSON_MESSAGE);
    };
    let report = match crate::huntress::parse_webhook(&body) {
        ParsedWebhook::IncidentReport(report) => report,
        ParsedWebhook::Invalid(reason) => {
            record_huntress_error(&state, &wf.id, &reason, now).await;
            return json_err(StatusCode::BAD_REQUEST, &reason);
        }
        ParsedWebhook::NotAnIncidentReport(event_type) => {
            record_huntress_accepted(&state, &wf.id, now).await;
            return huntress_answer(json!({
                "received": true,
                "eventType": event_type,
                "message": HUNTRESS_NOT_AN_INCIDENT_REPORT_MESSAGE,
            }));
        }
    };
    let event = report.trigger_event();
    if !report.is_watched_by(wf.trigger_arguments.get("organizations")) {
        record_huntress_accepted(&state, &wf.id, now).await;
        return huntress_answer(json!({
            "received": true,
            "event": event,
            "reportId": report.report_id,
            "skipped": true,
            "message": HUNTRESS_ORGANIZATION_NOT_WATCHED_MESSAGE,
        }));
    }

    // Off pauses the trigger: Huntress sends the event again, and it gets through once
    // the workflow is on. Checked after the signature, so a request that is not
    // Huntress's learns nothing about the workflow.
    if !wf.is_enabled {
        record_huntress_error(&state, &wf.id, HUNTRESS_WORKFLOW_OFF_MESSAGE, now).await;
        return json_err(
            StatusCode::SERVICE_UNAVAILABLE,
            HUNTRESS_WORKFLOW_OFF_MESSAGE,
        );
    }

    // Each delivery starts the workflow once, on whichever replica it reaches: Svix sends
    // again what was not answered in time, and Huntress can resend an event by hand.
    let delivery_key = format!("{HUNTRESS_DELIVERY_CACHE_NAMESPACE}-{}:{message_id}", wf.id);
    let delivery = match state
        .huntress_deliveries
        .acquire(&delivery_key, HUNTRESS_DELIVERY_REMEMBERED_FOR)
        .await
    {
        Ok(Some(delivery)) => delivery,
        Ok(None) => {
            record_huntress_accepted(&state, &wf.id, now).await;
            return huntress_answer(json!({
                "received": true,
                "event": event,
                "reportId": report.report_id,
                "duplicate": true,
                "message": HUNTRESS_DUPLICATE_MESSAGE,
            }));
        }
        Err(error) => {
            tracing::error!(workflow_id = %wf.id, %message_id, %error, "Could not check whether a Huntress delivery already started its workflow");
            return json_err(
                StatusCode::SERVICE_UNAVAILABLE,
                HUNTRESS_UNAVAILABLE_MESSAGE,
            );
        }
    };

    // Blocked project: refuse with 403 and forget delivery, without writing webhook error
    // (matches Node's `HuntressWebhookHandler.handle` catching `ProjectBlockedException`).
    let is_blocked = match state.store.is_project_blocked(&wf.project_id).await {
        Ok(true) => true,
        Ok(false) => match &state.auth_resolver {
            Some(resolver) => matches!(
                resolver.get_project(&wf.project_id).await,
                Ok(Some(project)) if project.is_blocked
            ),
            None => false,
        },
        Err(_) => false,
    };
    if is_blocked {
        if let Err(error) = state.huntress_deliveries.release(&delivery).await {
            tracing::error!(%error, "Could not forget a Huntress delivery for a blocked project");
        }
        return json_err(
            StatusCode::FORBIDDEN,
            crate::run_queue::PROJECT_BLOCKED_MESSAGE,
        );
    }

    let received_at = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    if let Err(e) = crate::engine::enqueue_workflow_run(
        state.store.as_ref(),
        state.queue.as_ref(),
        ExecuteWorkflowRequest {
            workflow_id: wf.id.clone(),
            workflow_log_id: None,
            data: report.delivery_values(&received_at),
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
        },
        None,
    )
    .await
    {
        // Not started: the delivery Huntress sends again must start it (forgetDelivery).
        if let Err(error) = state.huntress_deliveries.release(&delivery).await {
            tracing::error!(%error, "Could not forget a Huntress delivery that started nothing");
        }
        if let WorkflowError::ProjectBlocked(sentence) = e {
            return json_err(StatusCode::FORBIDDEN, &sentence);
        }
        let sentence = match e {
            WorkflowError::BadData(sentence) => sentence,
            _ => HUNTRESS_NOT_STARTED_MESSAGE.to_string(),
        };
        record_huntress_error(&state, &wf.id, &sentence, now).await;
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, &sentence);
    }

    record_huntress_accepted(&state, &wf.id, now).await;

    huntress_answer(json!({
        "received": true,
        "event": event,
        "reportId": report.report_id,
        "status": "Scheduled",
    }))
}

async fn record_huntress_accepted(state: &WorkflowState, workflow_id: &str, now: DateTime<Utc>) {
    if let Err(error) = state.store.record_webhook_accepted(workflow_id, now).await {
        tracing::error!(%workflow_id, %error, "HuntressWebhookHandler: could not record lastWebhookRequestAt");
    }
}

async fn record_huntress_error(
    state: &WorkflowState,
    workflow_id: &str,
    message: &str,
    now: DateTime<Utc>,
) {
    if let Err(error) = state
        .store
        .record_webhook_error(workflow_id, message, now)
        .await
    {
        tracing::error!(%workflow_id, %error, "HuntressWebhookHandler: could not record lastWebhookError");
    }
}

/// A Huntress request that was handled: answered 200, so Svix does not send it again.
fn huntress_answer(body: Value) -> Response {
    (StatusCode::OK, Json(body)).into_response()
}

/// How far from now a Standard Webhooks signature may be dated
/// (`STANDARD_WEBHOOK_TOLERANCE_IN_SECONDS`).
const STANDARD_WEBHOOK_TOLERANCE_SECS: i64 = 5 * 60;

/// The longest signature header Node reads (`MAX_HEADER_LENGTH`).
const STANDARD_WEBHOOK_MAX_HEADER_LENGTH: usize = 4096;

/// Node's `StandardWebhookSignature.verify` of a Huntress request
/// (Server/Utils/Webhook/StandardWebhookSignature.ts): the id of the message it verified,
/// or the sentence that says why it is refused. Standard Webhooks only: a request signed
/// any other way - with no id and no timestamp, which could be replayed for ever - is a
/// request with no signature.
fn verify_huntress_signature(
    secret: &str,
    headers: &HeaderMap,
    body: &str,
    now_secs: i64,
) -> Result<String, &'static str> {
    let id = standard_webhook_header(headers, ["svix-id", "webhook-id"]);
    let timestamp = standard_webhook_header(headers, ["svix-timestamp", "webhook-timestamp"]);
    let signature = standard_webhook_header(headers, ["svix-signature", "webhook-signature"]);
    let (Some(id), Some(timestamp), Some(signature)) = (id, timestamp, signature) else {
        return Err("The request has no webhook signature. Its svix-id, svix-timestamp and svix-signature headers are missing.");
    };
    // TIMESTAMP_PATTERN: /^[0-9]{1,15}$/, which any i64 holds.
    if timestamp.len() > 15 || !timestamp.bytes().all(|b| b.is_ascii_digit()) {
        return Err("The request's signature timestamp is not a number of seconds.");
    }
    let signed_at: i64 = timestamp.parse().unwrap_or_default();
    if (now_secs - signed_at).abs() > STANDARD_WEBHOOK_TOLERANCE_SECS {
        return Err("The request was signed more than five minutes from now. Check that this server's clock is right; a replayed request is refused this way too.");
    }
    let Some(key) = decode_standard_webhook_secret(secret) else {
        return Err("The saved signing secret is not a valid webhook secret.");
    };
    let expected = {
        use base64::Engine as _;
        let message = format!("{id}.{timestamp}.{body}");
        base64::engine::general_purpose::STANDARD.encode(hmac_sha256(&key, message.as_bytes()))
    };
    for part in signature.split(' ') {
        if let Some(("v1", presented)) = part.split_once(',') {
            if presented.len() == expected.len()
                && bool::from(presented.as_bytes().ct_eq(expected.as_bytes()))
            {
                return Ok(id);
            }
        }
    }
    Err("The request's signature does not match the signing secret. Copy the endpoint's signing secret from Huntress again.")
}

/// Node's `readHeader`: the first of `names` the request sent, trimmed, that is not empty
/// and not longer than [`STANDARD_WEBHOOK_MAX_HEADER_LENGTH`].
fn standard_webhook_header(headers: &HeaderMap, names: [&str; 2]) -> Option<String> {
    names.iter().find_map(|name| {
        node_header_text(headers, name).filter(|text| {
            !text.is_empty() && crate::js::utf16_len(text) <= STANDARD_WEBHOOK_MAX_HEADER_LENGTH
        })
    })
}

/// Node's `StandardWebhookSignature.decodeSecret`: the secret without its `whsec_`
/// prefix, matching `/^[A-Za-z0-9+/]+={0,2}$/` within 1,024 characters, read as
/// `Buffer.from(text, "base64")` reads it (padding optional, spare bits dropped), and
/// 16 to 512 bytes long.
fn decode_standard_webhook_secret(secret: &str) -> Option<Vec<u8>> {
    let trimmed = crate::js::js_trim(secret);
    let encoded = trimmed.strip_prefix("whsec_").unwrap_or(trimmed);
    let digits = encoded.trim_end_matches('=');
    let is_base64 = !digits.is_empty()
        && encoded.len() - digits.len() <= 2
        && encoded.len() <= 1024
        && digits
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    if !is_base64 {
        return None;
    }
    let mut key = Vec::with_capacity(digits.len() * 3 / 4);
    let (mut bits, mut bit_count) = (0u32, 0u32);
    for digit in digits.bytes() {
        let sextet = match digit {
            b'A'..=b'Z' => digit - b'A',
            b'a'..=b'z' => digit - b'a' + 26,
            b'0'..=b'9' => digit - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        bits = (bits << 6) | u32::from(sextet);
        bit_count += 6;
        if bit_count >= 8 {
            bit_count -= 8;
            key.push((bits >> bit_count) as u8);
            bits &= (1 << bit_count) - 1;
        }
    }
    (16..=512).contains(&key.len()).then_some(key)
}

/// HMAC-SHA256 of `message` under `key` (any key length is one HMAC takes).
fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    Hmac::<Sha256>::new_from_slice(key)
        .map(|mut mac| {
            mac.update(message);
            mac.finalize().into_bytes().to_vec()
        })
        .unwrap_or_default()
}

// ============================================================================
// 6. POST /workflow/incoming-email/trigger [cluster-key]
// ============================================================================

async fn handle_incoming_email_delivery(
    State(state): State<Arc<WorkflowState>>,
    RawQuery(raw_query): RawQuery,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    answer(deliver_email(&state, raw_query.as_deref(), &headers, peer, &raw_body).await)
}

/// `{ "status": <IncomingEmailTriggerDeliveryStatus> }`.
fn delivery_status(status: &str) -> Response {
    (StatusCode::OK, Json(json!({ "status": status }))).into_response()
}

/// `IncomingEmailWorkflowTrigger.deliverEmail`, at `INCOMING_EMAIL_TRIGGER_DELIVERY_PATH`:
/// an address that cannot be a workflow's is no workflow, before the email is asked for.
///
/// Not ported: the run's values are the email as it came, where Node's are
/// `IncomingEmailTrigger.getReturnValues` (its fields, normalized) with
/// MonitorPayloadRedaction's redactions; here only the address's key is masked.
async fn deliver_email(
    state: &WorkflowState,
    raw_query: Option<&str>,
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    raw_body: &[u8],
) -> Result<Response, Response> {
    let body = parse_request_body(headers, raw_body, false)?;
    verify_cluster_key(state, headers, peer, raw_query).await?;
    let secret_key = match body.get("secretKey") {
        Some(Value::String(key)) => crate::js::js_trim(key).to_lowercase(),
        _ => String::new(),
    };
    if !is_uuid(&secret_key) {
        return Ok(delivery_status("NoWorkflow"));
    }
    let Some(email) = body.get("email").filter(|email| email.is_object()) else {
        return Err(bad_request("The email to deliver is missing."));
    };
    let workflow = state
        .store
        .find_workflow_by_incoming_email_key(&secret_key)
        .await
        .map_err(error_answer)?;
    let Some(wf) = workflow else {
        return Ok(delivery_status("NoWorkflow"));
    };
    if wf.trigger_id.as_deref() != Some("incoming-email") {
        return Ok(delivery_status("NotIncomingEmailTrigger"));
    }
    if wf.is_archived {
        return Ok(delivery_status("WorkflowArchived"));
    }
    if !wf.is_enabled {
        return Ok(delivery_status("WorkflowDisabled"));
    }

    // The address's key is masked everywhere in what the run is handed.
    let masked = crate::redaction::redact_secrets_from_json(email, &[secret_key]);
    enqueue_run(state, run_request(wf.id, masked)).await?;
    Ok(delivery_status("Scheduled"))
}

// ============================================================================
// 7. POST /workflow/model/{projectId}/{modelId}/{type} [cluster-key]
// ============================================================================

/// A record event as its route names it: `/workflow/model/<projectId>/<model>/<event>`.
struct RecordEvent {
    project_id: String,
    model_id: String,
    event: String,
}

async fn handle_model_trigger(
    State(state): State<Arc<WorkflowState>>,
    Path((project_id, model_id, event)): Path<(String, String, String)>,
    OriginalUri(uri): OriginalUri,
    RawQuery(raw_query): RawQuery,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let record_event = RecordEvent {
        project_id,
        model_id,
        event,
    };
    let uri = uri.to_string();
    let triggered = model_trigger(
        &state,
        &record_event,
        &uri,
        raw_query.as_deref(),
        (&headers, peer),
        &raw_body,
    );
    answer(triggered.await)
}

/// `OnTriggerBaseModel.init` and `initTrigger`. Node has a route for each table and event
/// whose `enableWorkflowOn` gives it the trigger, and none for anything else, which its
/// default route answers before any cluster key is asked for. It answers `Triggered`
/// before it starts the runs, so a run that could not be started is only logged.
///
/// Unlike Node, a private incident, alert or episode - or a record of one - is refused
/// here with a 403 before any workflow is asked about (#8914): Node leaves that to the
/// service that reports the event and to the trigger step itself.
async fn model_trigger(
    state: &WorkflowState,
    record_event: &RecordEvent,
    uri: &str,
    raw_query: Option<&str>,
    (headers, peer): (&HeaderMap, Option<IpAddr>),
    raw_body: &[u8],
) -> Result<Response, Response> {
    let body = parse_request_body(headers, raw_body, false)?;
    let event = record_event.event.as_str();
    let table = match event {
        "on-create" | "on-update" | "on-delete" => find_model_table(&record_event.model_id, event),
        _ => None,
    };
    let Some(table) = table else {
        return Err(json_err(
            StatusCode::NOT_FOUND,
            &format!("Page not found - {uri}"),
        ));
    };
    verify_cluster_key(state, headers, peer, raw_query).await?;

    let data = body.get("data");
    let record_is_private_flag = data
        .and_then(|data| data.get("isPrivate"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let record_is_private_in_store = match data
        .and_then(|data| data.get("_id"))
        .and_then(Value::as_str)
    {
        Some(id) => {
            state
                .model_store
                .is_private_record(table.table_name, id)
                .await
        }
        None => false,
    };
    if (record_is_private_flag && PRIVATE_RECORD_TABLES.contains(&table.table_name))
        || record_is_private_in_store
    {
        return Err(json_err(
            StatusCode::FORBIDDEN,
            &workflow_private_record_refusal(table.singular_name),
        ));
    }

    let delivery = RecordDelivery {
        create_or_update_trigger: (event != "on-delete"
            && has_workflow_trigger(table, "on-create-or-update"))
        .then(|| format!("{}-on-create-or-update", record_event.model_id)),
        data,
        is_part_of_create: body.get("isPartOfCreate") == Some(&Value::Bool(true)),
        table,
    };
    start_record_runs(state, record_event, &delivery).await;
    Ok((StatusCode::OK, Json(json!({ "status": "Triggered" }))).into_response())
}

/// What a record event hands the workflows it starts.
struct RecordDelivery<'a> {
    /// The table's `on-create-or-update` trigger, when it has one and the event is a
    /// create or an update.
    create_or_update_trigger: Option<String>,
    /// `req.body.data`, as it came.
    data: Option<&'a Value>,
    /// `req.body.isPartOfCreate === true`: an update made while creating the record.
    is_part_of_create: bool,
    table: &'static PgTableDescriptor,
}

/// The rest of `initTrigger`: every enabled workflow of the project on the event's trigger
/// (or the table's create-or-update one) is started with `{ data }` - and `what-happened`
/// for create-or-update - except a create-or-update workflow on an update made while
/// creating, and an update its `listen-on` does not watch. Each run is queued even when
/// another fails, as `Promise.all` starts them all; failures are logged.
async fn start_record_runs(
    state: &WorkflowState,
    record_event: &RecordEvent,
    delivery: &RecordDelivery<'_>,
) {
    let event = record_event.event.as_str();
    let mut trigger_ids = vec![format!("{}-{event}", record_event.model_id)];
    trigger_ids.extend(delivery.create_or_update_trigger.clone());
    let workflows = match state
        .store
        .find_workflows_by_triggers(&record_event.project_id, &trigger_ids)
        .await
    {
        Ok(workflows) => workflows,
        Err(error) => {
            tracing::error!(project_id = %record_event.project_id, %error, "Could not find the workflows a record event starts");
            return;
        }
    };
    for wf in workflows {
        let is_create_or_update = delivery.create_or_update_trigger.is_some()
            && wf.trigger_id == delivery.create_or_update_trigger;
        if is_create_or_update && event == "on-update" && delivery.is_part_of_create {
            continue;
        }
        if event == "on-update"
            && !is_update_watched(&wf.trigger_arguments, delivery.data, delivery.table)
        {
            continue;
        }
        let mut values = Map::new();
        if let Some(data) = delivery.data {
            values.insert("data".to_string(), data.clone());
        }
        if is_create_or_update {
            let what_happened = if event == "on-create" {
                "created"
            } else {
                "updated"
            };
            values.insert("what-happened".to_string(), Value::from(what_happened));
        }
        let workflow_id = wf.id.clone();
        if let Err(refusal) = enqueue_run(state, run_request(wf.id, Value::Object(values))).await {
            tracing::error!(%workflow_id, status = %refusal.status(), "Could not start a workflow on a record event");
        }
    }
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
                WorkflowError::NotAuthorized("a".into()),
                StatusCode::UNPROCESSABLE_ENTITY,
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
}
