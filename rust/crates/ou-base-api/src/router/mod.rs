//! Generic `BaseApiRouter` factory mounting CRUD HTTP routes for all 659 CRUD-enabled
//! models (out of 707 Postgres tables in `ou-schema-ir::pg_tables()`).

use crate::archivable_usage::{
    count_bulk_usage, count_single_usage, is_archivable_value_table, ArchivableValuesUsage,
};
use crate::auth::{
    extract_request_id, resolve_caller, AuthRefusal, AuthRequestInput, AuthResolver, RefusedBy,
};
use crate::js::{
    is_js_whitespace, is_safe_integer, js_number, js_number_to_string, js_parse_int, js_string,
};
use crate::record_ownership::read_record_ownership;
use crate::wire_response::encode_row_for_wire;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Router;
use ou_auth::request_origin::{RequestOrigin, RequestOriginReader};
use ou_crypto::extract_inline_image_tokens;
use ou_db_pg::rbac::answer_of_create;
use ou_db_pg::{
    has_markdown_columns, is_retired_column, list_order_spec, parse_list_changes, validate_uuid,
    CreateBy, DatabaseRequestType, DbError, DeleteBy, FindBy, InteractionProps, OwnerTableRegistry,
    PgExecutor, PgHooks, PgService, PgServiceConfig, ReadReplicaRouter, UpdateBy,
};
use ou_runtime::app_metrics::health::{self as fault_metrics, FaultClass, RecordedFault};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use ou_security::LARGE_REQUEST_BODY_BYTES;
use ou_wire::{
    build_error_response, deserialize_value, format_fields_left_out, read_whole_numbers,
    serialize_value, ErrorField, ExceptionCode, ListData, PaginationQuery, WireErrorResponse,
    DEFAULT_LIMIT, HEADER_FIELDS_LEFT_OUT, LIMIT_PER_PROJECT,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

mod handlers;
#[cfg(test)]
mod tests;

use handlers::{
    handle_archivable_usage_bulk, handle_archivable_usage_single, handle_count,
    handle_count_by_group, handle_create, handle_delete_item, handle_get_item, handle_get_list,
    handle_markdown_files, handle_move_item, handle_record_ownership, handle_update_item,
};
pub use handlers::{middleware_error_answer, render_rows_as_csv, route_error_answer};

/// The models whose routes are named with capitals (`/onCallDutyPolicy-owner-user`), by the name in
/// lower case.
static MODELS_NAMED_WITH_CAPITALS: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    pg_tables()
        .iter()
        .filter_map(|table| table.crud_api_path)
        .map(|route| route.trim_start_matches('/'))
        .filter(|name| name.bytes().any(|b| b.is_ascii_uppercase()))
        .map(|name| (name.to_ascii_lowercase(), name))
        .collect()
});

/// The name of the model `lower` stands for, as its routes are written, when they are written with
/// capitals. Express matched a path in any case, so clients may write it in any; Axum matches it
/// only as the route is written.
pub fn model_named_with_capitals(lower: &str) -> Option<&'static str> {
    MODELS_NAMED_WITH_CAPITALS.get(lower).copied()
}

/// Descriptor of an inline Markdown file returned by `GET|POST /<path>/:id/markdown-files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkdownFileEntry {
    /// Inline image access token.
    pub token: String,
    /// Original file name.
    pub name: String,
    /// MIME content type.
    pub content_type: String,
    /// Base64-encoded file bytes.
    pub data_base64: String,
}

/// Pluggable inline Markdown file reader backing `GET|POST /<path>/:id/markdown-files`.
#[async_trait]
pub trait MarkdownFilesResolver: Send + Sync {
    /// Resolves inline image tokens extracted from a caller-readable record.
    /// Returns `(files_found, left_out_tokens)`.
    async fn resolve_tokens(
        &self,
        tokens: &[String],
        props: &InteractionProps,
    ) -> Result<(Vec<MarkdownFileEntry>, Vec<String>), DbError>;
}

/// Test `MarkdownFilesResolver` returning tokens as `leftOut` when no blob store is wired.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct NoopMarkdownFilesResolver;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl MarkdownFilesResolver for NoopMarkdownFilesResolver {
    async fn resolve_tokens(
        &self,
        tokens: &[String],
        _props: &InteractionProps,
    ) -> Result<(Vec<MarkdownFileEntry>, Vec<String>), DbError> {
        Ok((Vec::new(), tokens.to_vec()))
    }
}

/// Configuration for building a `BaseApiRouter`.
pub struct BaseApiConfig {
    /// Underlying Postgres executor (`SqlxPgExecutor` or `InMemoryPgExecutor`).
    pub executor: Arc<dyn PgExecutor>,
    /// Authentication & tenant resolver (`AuthResolver`).
    pub auth_resolver: Arc<dyn AuthResolver>,
    /// Core `PgService` configuration (encryption keys, RBAC, emitters, replica router).
    pub service_config: PgServiceConfig,
    /// Optional per-model `PgHooks` overrides keyed by exact Postgres table name.
    pub hooks: HashMap<&'static str, Arc<dyn PgHooks>>,
    /// Optional inline Markdown file resolver for `/:id/markdown-files`.
    pub markdown_files_resolver: Option<Arc<dyn MarkdownFilesResolver>>,
    /// Optional URL mount prefix (e.g. `""` or `"/api"`).
    pub mount_prefix: String,
}

impl std::fmt::Debug for BaseApiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BaseApiConfig")
            .field("mount_prefix", &self.mount_prefix)
            .field("hook_count", &self.hooks.len())
            .field(
                "has_markdown_resolver",
                &self.markdown_files_resolver.is_some(),
            )
            .finish()
    }
}

/// Why a create route refuses a create before it makes it (what a [`CreateGate`] answers):
/// the error the route answers with, as it answers its others, and the `Retry-After` a limit
/// tells the caller to wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRefusal {
    /// What the request is told.
    pub error: DbError,
    /// How many seconds to wait before asking again, when a limit refused it.
    pub retry_after_seconds: Option<u64>,
}

/// What a create route asks before it creates, once it knows who asks (Node's
/// `BaseAPI.onBeforeCreate`): a refusal is the route's answer, and nothing is created.
#[async_trait]
pub trait CreateGate: Send + Sync {
    /// Whether the caller `props` names may go on to create a `table` record, in the request
    /// that came with `headers` over a connection from `peer`.
    async fn before_create(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
    ) -> Result<(), CreateRefusal>;
}

/// Shared runtime state held by every mounted `BaseApiRouter` handler.
#[derive(Clone)]
pub struct BaseApiState {
    service: Arc<PgService>,
    auth_resolver: Arc<dyn AuthResolver>,
    markdown_resolver: Option<Arc<dyn MarkdownFilesResolver>>,
    create_gate: Option<Arc<dyn CreateGate>>,
    request_origins: RequestOriginReader,
}

impl BaseApiState {
    /// The routes over `service`, whose callers `auth_resolver` tells apart. A running server
    /// hands over the service everything else on it writes through, so that what is written here
    /// is announced as all its writes are.
    pub fn new(service: Arc<PgService>, auth_resolver: Arc<dyn AuthResolver>) -> Self {
        Self {
            service,
            auth_resolver,
            markdown_resolver: None,
            create_gate: None,
            request_origins: RequestOriginReader::default(),
        }
    }

    /// Reads the images of a record's Markdown with `resolver`.
    pub fn with_markdown_files(mut self, resolver: Arc<dyn MarkdownFilesResolver>) -> Self {
        self.markdown_resolver = Some(resolver);
        self
    }

    /// Asks `gate` before each create the routes make.
    pub fn with_create_gate(mut self, gate: Arc<dyn CreateGate>) -> Self {
        self.create_gate = Some(gate);
        self
    }

    /// Reads where a request came from with `reader`.
    pub fn with_request_origins(mut self, reader: RequestOriginReader) -> Self {
        self.request_origins = reader;
        self
    }
}

/// The address of the connection a request came over: the client's own, where it reaches the
/// server without a proxy.
struct Peer(Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        Ok(Self(peer.map(|ConnectInfo(address)| address.ip())))
    }
}

/// Where a request came from: what a change to an account tells its owner.
struct AskedFrom(RequestOrigin);

impl FromRequestParts<BaseApiState> for AskedFrom {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &BaseApiState,
    ) -> Result<Self, Infallible> {
        let Peer(peer) = Peer::from_request_parts(parts, state).await?;
        Ok(Self(state.request_origins.read(&parts.headers, peer)))
    }
}

impl std::fmt::Debug for BaseApiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BaseApiState")
            .field("service", &self.service)
            .finish()
    }
}

/// Summary of mounted routes produced by `BaseApiRouter::build_with_stats`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedRouteSummary {
    /// Total Postgres models in `ou-schema-ir::pg_tables()`.
    pub total_pg_models: usize,
    /// Total CRUD-enabled models mounted (`crud_api_path.is_some()`, but
    /// [`TABLES_WITHOUT_ROUTES`]).
    pub mounted_crud_models: usize,
    /// Models with conditional `/:id/markdown-files` routes mounted.
    pub markdown_files_models: usize,
    /// Models with conditional `/record-ownership` routes mounted.
    pub record_ownership_models: usize,
    /// Models with conditional `/:id/move` routes mounted.
    pub move_in_list_models: usize,
}

/// The tables with a CRUD path that no route serves, as Node served none: their rows are
/// OneUptime's own to write and to end - the sessions people and private pages' readers are
/// signed in with, which Identity lists and ends, and the links that open a license.
pub const TABLES_WITHOUT_ROUTES: [&str; 5] = [
    "DashboardPrivateUserSession",
    "EnterpriseLicenseAccessLink",
    "FormPrivateUserSession",
    "StatusPagePrivateUserSession",
    "UserSession",
];

/// Generic `BaseAPI` router factory mounting all CRUD endpoints from `ou-schema-ir`.
#[derive(Debug, Clone, Copy)]
pub struct BaseApiRouter;

impl BaseApiRouter {
    /// Builds an Axum `Router` mounting every CRUD-enabled table in `ou-schema-ir::pg_tables()`
    /// but [`TABLES_WITHOUT_ROUTES`].
    pub fn build(config: BaseApiConfig) -> Router {
        Self::build_with_summary(config).0
    }

    /// Builds the Axum `Router` and returns exact mounted route statistics.
    pub fn build_with_summary(config: BaseApiConfig) -> (Router, MountedRouteSummary) {
        let mut service = PgService::new(config.executor, config.service_config);
        for (table_name, hooks) in config.hooks {
            service.register_hooks(table_name, hooks);
        }
        let mut state = BaseApiState::new(Arc::new(service), config.auth_resolver);
        state.markdown_resolver = config.markdown_files_resolver;
        Self::mount(state, &config.mount_prefix)
    }

    /// [`Self::build`] over `state`, under `mount_prefix`.
    pub fn build_on(state: BaseApiState, mount_prefix: &str) -> Router {
        Self::mount(state, mount_prefix).0
    }

    fn mount(state: BaseApiState, mount_prefix: &str) -> (Router, MountedRouteSummary) {
        let prefix = mount_prefix.trim_end_matches('/').to_string();
        let tables = pg_tables();
        let mut router = Router::new();
        let mut summary = MountedRouteSummary {
            total_pg_models: tables.len(),
            mounted_crud_models: 0,
            markdown_files_models: 0,
            record_ownership_models: 0,
            move_in_list_models: 0,
        };

        for table in tables {
            let Some(crud_path) = table.crud_api_path else {
                continue;
            };
            if TABLES_WITHOUT_ROUTES.contains(&table.table_name) {
                continue;
            }
            summary.mounted_crud_models += 1;
            let base = format!("{prefix}{crud_path}");

            // POST <path> (createItem)
            let create_route = post(
                move |State(st): State<BaseApiState>,
                      peer: Peer,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_create(&st, table, peer, headers, qp, body).await
                },
            );
            let create_route = if crud_create_uses_large_body_limit(crud_path) {
                create_route.layer(DefaultBodyLimit::max(LARGE_REQUEST_BODY_BYTES))
            } else {
                create_route
            };
            router = router.route(&base, create_route);

            // POST|GET <path>/get-list
            let list_path = format!("{base}/get-list");
            router = router.route(
                &list_path,
                post(
                    move |State(st): State<BaseApiState>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_get_list(&st, table, headers, qp, body).await
                    },
                )
                .get(
                    move |State(st): State<BaseApiState>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        handle_get_list(&st, table, headers, qp, Bytes::new()).await
                    },
                ),
            );

            // POST <path>/count
            let count_path = format!("{base}/count");
            router = router.route(
                &count_path,
                post(
                    move |State(st): State<BaseApiState>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_count(&st, table, headers, qp, body).await
                    },
                ),
            );

            // POST <path>/count-by-group
            let cbg_path = format!("{base}/count-by-group");
            router = router.route(
                &cbg_path,
                post(
                    move |State(st): State<BaseApiState>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_count_by_group(&st, table, headers, qp, body).await
                    },
                ),
            );

            // POST|GET <path>/{id}/get-item
            let get_item_path = format!("{base}/{{id}}/get-item");
            router = router.route(
                &get_item_path,
                post(
                    move |State(st): State<BaseApiState>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_get_item(&st, table, id, headers, qp, body).await
                    },
                )
                .get(
                    move |State(st): State<BaseApiState>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        handle_get_item(&st, table, id, headers, qp, Bytes::new()).await
                    },
                ),
            );

            // PUT <path>/{id} and DELETE <path>/{id}
            let by_id_path = format!("{base}/{{id}}");
            let by_id_route = put(
                move |State(st): State<BaseApiState>,
                      Path(id): Path<String>,
                      asked_from: AskedFrom,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_update_item(&st, table, id, asked_from, headers, qp, body).await
                },
            )
            .delete(
                move |State(st): State<BaseApiState>,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_delete_item(&st, table, id, headers, qp, body).await
                },
            );
            let by_id_route = if crud_update_uses_large_body_limit(crud_path) {
                by_id_route.layer(DefaultBodyLimit::max(LARGE_REQUEST_BODY_BYTES))
            } else {
                by_id_route
            };
            router = router.route(&by_id_path, by_id_route);

            // POST <path>/{id}/update-item
            let update_item_path = format!("{base}/{{id}}/update-item");
            let update_item_route = post(
                move |State(st): State<BaseApiState>,
                      Path(id): Path<String>,
                      asked_from: AskedFrom,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_update_item(&st, table, id, asked_from, headers, qp, body).await
                },
            );
            let update_item_route = if crud_update_uses_large_body_limit(crud_path) {
                update_item_route.layer(DefaultBodyLimit::max(LARGE_REQUEST_BODY_BYTES))
            } else {
                update_item_route
            };
            router = router.route(&update_item_path, update_item_route);

            // POST <path>/{id}/delete-item
            let delete_item_path = format!("{base}/{{id}}/delete-item");
            router = router.route(
                &delete_item_path,
                post(
                    move |State(st): State<BaseApiState>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_delete_item(&st, table, id, headers, qp, body).await
                    },
                ),
            );

            // Conditional: GET|POST <path>/{id}/markdown-files
            if has_markdown_columns(table) {
                summary.markdown_files_models += 1;
                let md_path = format!("{base}/{{id}}/markdown-files");
                router = router.route(
                    &md_path,
                    get(
                        move |State(st): State<BaseApiState>,
                              Path(id): Path<String>,
                              headers: HeaderMap,
                              Query(qp): Query<HashMap<String, String>>| async move {
                            handle_markdown_files(&st, table, id, headers, qp).await
                        },
                    )
                    .post(
                        move |State(st): State<BaseApiState>,
                              Path(id): Path<String>,
                              headers: HeaderMap,
                              Query(qp): Query<HashMap<String, String>>| async move {
                            handle_markdown_files(&st, table, id, headers, qp).await
                        },
                    ),
                );
            }

            // Conditional: POST <path>/record-ownership
            if OwnerTableRegistry::has_owner_tables(table.table_name) {
                summary.record_ownership_models += 1;
                let own_path = format!("{base}/record-ownership");
                router = router.route(
                    &own_path,
                    post(
                        move |State(st): State<BaseApiState>,
                              headers: HeaderMap,
                              Query(qp): Query<HashMap<String, String>>,
                              body: Bytes| async move {
                            handle_record_ownership(&st, table, headers, qp, body).await
                        },
                    ),
                );
            }

            // Conditional: POST <path>/{id}/move
            if list_order_spec(table.table_name).is_some() {
                summary.move_in_list_models += 1;
                let move_path = format!("{base}/{{id}}/move");
                router = router.route(
                    &move_path,
                    post(
                        move |State(st): State<BaseApiState>,
                              Path(id): Path<String>,
                              headers: HeaderMap,
                              Query(qp): Query<HashMap<String, String>>,
                              body: Bytes| async move {
                            handle_move_item(&st, table, id, headers, qp, body).await
                        },
                    ),
                );
            }

            // Conditional: ArchivableValueAPI (POST|GET <path>/{id}/usage, POST <path>/usage)
            if is_archivable_value_table(table.table_name) {
                let single_usage_path = format!("{base}/{{id}}/usage");
                let bulk_usage_path = format!("{base}/usage");
                router = router
                    .route(
                        &single_usage_path,
                        post(
                            move |State(st): State<BaseApiState>,
                                  Path(id): Path<String>,
                                  headers: HeaderMap,
                                  Query(qp): Query<HashMap<String, String>>,
                                  body: Bytes| async move {
                                handle_archivable_usage_single(&st, table, id, headers, qp, body)
                                    .await
                            },
                        )
                        .get(
                            move |State(st): State<BaseApiState>,
                                  Path(id): Path<String>,
                                  headers: HeaderMap,
                                  Query(qp): Query<HashMap<String, String>>| async move {
                                handle_archivable_usage_single(
                                    &st,
                                    table,
                                    id,
                                    headers,
                                    qp,
                                    Bytes::new(),
                                )
                                .await
                            },
                        ),
                    )
                    .route(
                        &bulk_usage_path,
                        post(
                            move |State(st): State<BaseApiState>,
                                  headers: HeaderMap,
                                  Query(qp): Query<HashMap<String, String>>,
                                  body: Bytes| async move {
                                handle_archivable_usage_bulk(&st, table, headers, qp, body).await
                            },
                        ),
                    );
            }
        }

        (router.with_state(state), summary)
    }
}

/// CRUD paths that Node's `RequestBodyLimit.ts` grants 50 MiB on `POST /api<path>`
/// (`POST /api/file` uploads travel as JSON byte arrays where 10 MB is ~36 MB JSON;
/// status pages, notification templates, dashboards, and AI agent tasks carry large
/// inline HTML/CSS/scripts, widgets, or prompts).
fn crud_create_uses_large_body_limit(crud_path: &str) -> bool {
    matches!(
        crud_path,
        "/file"
            | "/status-page"
            | "/status-page-subscriber-notification-template"
            | "/dashboard"
            | "/ai-agent-task"
            | "/ai-agent-task-log"
    )
}

/// CRUD paths that Node's `RequestBodyLimit.ts` grants 50 MiB on `PUT /api<path>/:id`
/// and `POST /api<path>/:id/update-item`.
fn crud_update_uses_large_body_limit(crud_path: &str) -> bool {
    matches!(
        crud_path,
        "/status-page"
            | "/status-page-subscriber-notification-template"
            | "/dashboard"
            | "/ai-agent-task"
            | "/ai-agent-task-log"
    )
}
