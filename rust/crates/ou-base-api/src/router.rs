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
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Router;
use ou_crypto::extract_inline_image_tokens;
use ou_db_pg::{
    has_markdown_columns, is_retired_column, list_order_spec, parse_list_changes, validate_uuid,
    CreateBy, DatabaseRequestType, DbError, DeleteBy, FindBy, InteractionProps, OwnerTableRegistry,
    PgExecutor, PgHooks, PgService, PgServiceConfig, ReadReplicaRouter, UpdateBy,
};
use ou_runtime::app_metrics::health::{self as fault_metrics, FaultClass, RecordedFault};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use ou_security::LARGE_REQUEST_BODY_BYTES;
use ou_wire::{
    build_error_response, deserialize_value, format_fields_left_out, serialize_value, ErrorField,
    ExceptionCode, ListData, PaginationQuery, WireErrorResponse, DEFAULT_LIMIT,
    HEADER_FIELDS_LEFT_OUT, LIMIT_PER_PROJECT,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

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
    /// that came with `headers`.
    async fn before_create(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
        headers: &HeaderMap,
    ) -> Result<(), CreateRefusal>;
}

/// Shared runtime state held by every mounted `BaseApiRouter` handler.
#[derive(Clone)]
pub struct BaseApiState {
    service: Arc<PgService>,
    auth_resolver: Arc<dyn AuthResolver>,
    markdown_resolver: Option<Arc<dyn MarkdownFilesResolver>>,
    create_gate: Option<Arc<dyn CreateGate>>,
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
        Self::build_gated(config, None)
    }

    /// [`Self::build`], with `gate` asked before each create the routes make.
    pub fn build_with_create_gate(config: BaseApiConfig, gate: Arc<dyn CreateGate>) -> Router {
        Self::build_gated(config, Some(gate)).0
    }

    fn build_gated(
        config: BaseApiConfig,
        create_gate: Option<Arc<dyn CreateGate>>,
    ) -> (Router, MountedRouteSummary) {
        let mut pg_service = PgService::new(config.executor, config.service_config);
        for (table_name, hooks) in config.hooks {
            pg_service.register_hooks(table_name, hooks);
        }
        let state = BaseApiState {
            service: Arc::new(pg_service),
            auth_resolver: config.auth_resolver,
            markdown_resolver: config.markdown_files_resolver,
            create_gate,
        };

        let prefix = config.mount_prefix.trim_end_matches('/').to_string();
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
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_create(&st, table, headers, qp, body).await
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
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_update_item(&st, table, id, headers, qp, body).await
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
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_update_item(&st, table, id, headers, qp, body).await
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

// ============================================================================
// HTTP Handlers & Wire Helpers
// ============================================================================

/// What the keys begin with under which a hook keeps, in a write's `misc_data_props`, what one of
/// its stages read for a later one (`__ou_subscriber_update_notification_cols`, say). Only hooks
/// write them, and each drops its own in its first stage; Node's clients never send one.
const HOOK_STATE_KEY_PREFIX: &str = "__";

/// A request's `miscDataProps`, as a create, an update or a delete hands them to the table's
/// hooks: without the keys hooks keep their own state under ([`HOOK_STATE_KEY_PREFIX`]).
fn request_misc_data_props(misc: &Map<String, Value>) -> Map<String, Value> {
    misc.iter()
        .filter(|(key, _)| !key.starts_with(HOOK_STATE_KEY_PREFIX))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn parse_sanitized_body(bytes: &Bytes) -> Result<Map<String, Value>, DbError> {
    if bytes.is_empty() {
        return Ok(Map::new());
    }
    let raw: Value = serde_json::from_slice(bytes)
        .map_err(|e| DbError::BadData(format!("Invalid JSON body: {e}")))?;
    let wire = deserialize_value(&raw, false)
        .map_err(|e| DbError::BadData(format!("Invalid wire payload: {e}")))?;
    match serialize_value(&wire) {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        _ => Err(DbError::BadData(
            "Request body must be a JSON object.".to_string(),
        )),
    }
}

/// The columns a read's request names (`select`): none when it names none, as Node's BaseAPI
/// reads a missing select (`JSONFunctions.deserialize` of nothing is `{}`).
fn selected_columns(body: &Map<String, Value>) -> Map<String, Value> {
    body.get("select")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// Extracts top-level keys of `"sort"` in their exact JSON wire order so multi-key
/// sorts (e.g. `{"order":"ASC","createdAt":"ASC"}`) do not get re-ordered alphabetically
/// by `serde_json::Map`'s `BTreeMap`.
fn extract_sort_keys(bytes: &Bytes) -> Option<Vec<String>> {
    struct SortKeyCollector;
    impl<'de> serde::de::Visitor<'de> for SortKeyCollector {
        type Value = Vec<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON object")
        }
        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut keys = Vec::new();
            while let Some((k, _)) = map.next_entry::<String, serde::de::IgnoredAny>()? {
                keys.push(k);
            }
            Ok(keys)
        }
    }

    struct OrderedSortKeys(Vec<String>);
    impl<'de> Deserialize<'de> for OrderedSortKeys {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer
                .deserialize_map(SortKeyCollector)
                .map(OrderedSortKeys)
        }
    }

    struct RootVisitor;
    impl<'de> serde::de::Visitor<'de> for RootVisitor {
        type Value = Option<Vec<String>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON object")
        }
        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut found = None;
            while let Some(key) = map.next_key::<String>()? {
                if key == "sort" {
                    found = map
                        .next_value::<Option<OrderedSortKeys>>()
                        .ok()
                        .flatten()
                        .map(|o| o.0);
                } else {
                    let _ = map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(found)
        }
    }

    struct Root(Option<Vec<String>>);
    impl<'de> Deserialize<'de> for Root {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            deserializer.deserialize_map(RootVisitor).map(Root)
        }
    }

    if bytes.is_empty() {
        return None;
    }
    serde_json::from_slice::<Root>(bytes)
        .ok()
        .and_then(|r| r.0)
        .filter(|keys| !keys.is_empty())
}

fn json_response(
    status: StatusCode,
    body: impl Serialize,
    extra_headers: Vec<(HeaderName, HeaderValue)>,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for (k, v) in extra_headers {
        headers.insert(k, v);
    }
    (status, headers, axum::Json(body)).into_response()
}

/// A CSV export, with the headers Node's `Response.setCsvResponseHeaders` sends: a download,
/// never sniffed as anything else, and sandboxed should a browser show it.
fn csv_response(csv_text: String) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"export.csv\""),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'; frame-ancestors 'none'"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::OK, headers, csv_text).into_response()
}

/// What `StartServer.expressErrorHandler` answers an error a route hands to `next(err)` with:
/// the reason in `error`, beside what the exception adds (`getErrorDetails`), at its status. A
/// failure that is not one of OneUptime's exceptions (the database's own, which Node passes on
/// as the driver threw it) is answered as unexplained (`sendUnexplainedError`): its detail is
/// the server's, and is kept in the log.
pub fn route_error_answer(err: &DbError, request_id: Option<&str>) -> WireErrorResponse {
    match err {
        DbError::Database(detail) => {
            let wire = build_error_response(
                ExceptionCode::ServerException,
                "",
                ErrorField::Error,
                None,
                request_id,
                None,
            );
            let reference = wire
                .body
                .get("reference")
                .and_then(Value::as_str)
                .unwrap_or("");
            tracing::error!(
                request_id = request_id.unwrap_or(""),
                reference = reference,
                error = %detail,
                "a request failed in the database"
            );
            wire
        }
        other => other.to_wire_error(ErrorField::Error, request_id),
    }
}

/// What `Response.sendErrorResponse` answers a refusal of `UserMiddleware` or
/// `McpDelegationAuthorization` with: the reason in `message`, beside what the exception adds.
pub fn middleware_error_answer(err: &DbError, request_id: Option<&str>) -> WireErrorResponse {
    err.to_wire_error(ErrorField::Message, request_id)
}

fn wire_response(wire: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    // Whole seconds, so always a header value.
    let retry_after = wire
        .retry_after
        .and_then(|seconds| HeaderValue::from_str(&seconds).ok())
        .map(|value| (header::RETRY_AFTER, value));
    json_response(status, wire.body, retry_after.into_iter().collect())
}

fn fault_of_db_error(err: &DbError) -> (FaultClass, &'static str) {
    match err {
        DbError::BadData(_) => (FaultClass::UserError, "BadDataException"),
        DbError::ReauthenticationRequired { .. } => (
            FaultClass::ExpectedDenial,
            "ReauthenticationRequiredException",
        ),
        DbError::NameTaken { .. } => (FaultClass::UserError, "NameTakenException"),
        DbError::ValueTaken { .. } => (FaultClass::UserError, "ValueTakenException"),
        DbError::NotAuthenticated(_) => (FaultClass::ExpectedDenial, "NotAuthenticatedException"),
        DbError::PaymentRequired(_) => (FaultClass::ExpectedDenial, "PaymentRequiredException"),
        DbError::Forbidden(_) => (FaultClass::ExpectedDenial, "ForbiddenException"),
        DbError::NotFound(_) => (FaultClass::UserError, "NotFoundException"),
        DbError::TenantNotFound(_) => (FaultClass::UserError, "TenantNotFoundException"),
        DbError::SsoRequired(_) => (FaultClass::ExpectedDenial, "SsoAuthorizationException"),
        DbError::Conflict(_) => (FaultClass::ExpectedDenial, "ConflictException"),
        DbError::NotAuthorized(_) => (FaultClass::ExpectedDenial, "NotAuthorizedException"),
        DbError::TooManyRequests(_) => (FaultClass::ExpectedDenial, "TooManyRequestsException"),
        DbError::Database(_) => (FaultClass::CodeFault, "ServerException"),
        DbError::ServiceUnavailable(_) => {
            (FaultClass::Infrastructure, "ServiceUnavailableException")
        }
        DbError::QueryTimeout(_) => (FaultClass::Infrastructure, "QueryTimeoutException"),
    }
}

fn wire_response_for_fault(err: &DbError, wire: WireErrorResponse) -> Response {
    let (class, error_type) = fault_of_db_error(err);
    fault_metrics::record_fault(class, error_type);
    let mut resp = wire_response(wire);
    resp.extensions_mut().insert(RecordedFault);
    resp
}

/// An error of the route's own, or of the service it asked: `next(err)`.
fn error_response(err: &DbError, request_id: Option<&str>) -> Response {
    wire_response_for_fault(err, route_error_answer(err, request_id))
}

/// A refusal of the middleware the route runs behind, answered by whoever refused it.
fn refusal_response(refusal: &AuthRefusal, request_id: Option<&str>) -> Response {
    let wire = match refusal.refused_by {
        RefusedBy::Middleware => middleware_error_answer(&refusal.error, request_id),
        RefusedBy::ErrorHandler => route_error_answer(&refusal.error, request_id),
    };
    wire_response_for_fault(&refusal.error, wire)
}

/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE` and
/// `DatabaseCommonInteractionPropsUtil.AUTHENTICATION_REQUIRED_MESSAGE`: a request that needs
/// someone signed in, made by no one.
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// `UserMiddleware.requireUserAuthentication`, which a route that moves or reports on records
/// runs behind: a request made by no one is refused before the route runs.
fn require_user_authentication(props: &InteractionProps) -> Result<(), AuthRefusal> {
    if props.is_anonymous() {
        return Err(AuthRefusal::by_middleware(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        )));
    }
    Ok(())
}

async fn auth_for(
    state: &BaseApiState,
    headers: HeaderMap,
    query_params: HashMap<String, String>,
    body: Option<Map<String, Value>>,
) -> Result<InteractionProps, AuthRefusal> {
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params,
        headers,
        body,
    };
    resolve_caller(state.auth_resolver.as_ref(), &input).await
}

/// A list's `skip` or `limit` as `BaseAPI.getList` reads it: the query string's when it is not
/// empty, else the body's when it is there, as `parseInt(value, 10) || fallback`. There is no
/// `offset`.
fn list_param(
    qp: &HashMap<String, String>,
    body: &Map<String, Value>,
    key: &str,
    fallback: i64,
) -> i64 {
    let text = match (qp.get(key).filter(|q| !q.is_empty()), body.get(key)) {
        (Some(query), _) => query.clone(),
        (None, Some(value)) => js_string(value),
        (None, None) => return fallback,
    };
    js_parse_int(&text).filter(|n| *n != 0).unwrap_or(fallback)
}

fn parse_bool_param(qp: &HashMap<String, String>, body: &Map<String, Value>, key: &str) -> bool {
    if let Some(s) = qp.get(key) {
        return s.trim().eq_ignore_ascii_case("true");
    }
    match body.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// What `BaseAPI.getCountUpTo` refuses a `countUpTo` that is not a whole number of at least 1 with.
const COUNT_UP_TO_MESSAGE: &str = "The list's countUpTo must be a whole number of at least 1. Send one, such as 10000, or leave it out to count every record.";

/// `BaseAPI.getCountUpTo`: the query string's `countUpTo` when it is there, else the body's;
/// none when it is `null` or empty; else `Number(...)` of it, which must be a safe integer of
/// at least 1 (`"1e3"`, `"0x10"` and `12.0` are; `"   "` is `0`, and is not).
fn parse_count_up_to(
    qp: &HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<Option<u64>, DbError> {
    let value = match qp.get("countUpTo") {
        Some(query) => Value::String(query.clone()),
        None => match body.get("countUpTo") {
            Some(value) => value.clone(),
            None => return Ok(None),
        },
    };
    let number = match &value {
        Value::Null => return Ok(None),
        Value::String(text) if text.is_empty() => return Ok(None),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        other => js_number(&js_string(other)),
    };
    if is_safe_integer(number) && number >= 1.0 {
        Ok(Some(number as u64))
    } else {
        Err(DbError::BadData(COUNT_UP_TO_MESSAGE.to_string()))
    }
}

async fn handle_create(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let gate_headers = state.create_gate.as_ref().map(|_| headers.clone());
    let props = match auth_for(state, headers, qp, Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    if let (Some(gate), Some(headers)) = (state.create_gate.as_ref(), gate_headers.as_ref()) {
        if let Err(refusal) = gate.before_create(table, &props, headers).await {
            let mut answer = error_response(&refusal.error, req_id.as_deref());
            if let Some(seconds) = refusal.retry_after_seconds {
                answer
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from(seconds.max(1)));
            }
            return answer;
        }
    }

    let mut data = match body.get("data").and_then(Value::as_object) {
        Some(obj) => obj.clone(),
        None => {
            return error_response(
                &DbError::BadData(
                    "Invalid request body. Expected { \"data\": { ...fields... } }.".to_string(),
                ),
                req_id.as_deref(),
            )
        }
    };

    // Track retired columns and clear top-level `_id`/`id` (BaseAPI create parity)
    let mut initial_left_out = Vec::new();
    for key in data.keys() {
        if is_retired_column(table, key) {
            initial_left_out.push(key.clone());
        }
    }
    data.remove("_id");
    data.remove("id");

    let mut create_by = CreateBy::new(data, props);
    create_by.fields_left_out = initial_left_out;
    // What the request sends beside the record, never what a hook keeps between its stages.
    if let Some(misc) = body.get("miscDataProps").and_then(Value::as_object) {
        create_by.misc_data_props = request_misc_data_props(misc);
    }

    match state.service.create_with(table, create_by).await {
        Ok(res) => {
            let refs: Vec<&str> = res.fields_left_out.iter().map(String::as_str).collect();
            let mut extra_headers = Vec::new();
            // Column names, so always a header value.
            if let Some(left_out) = format_fields_left_out(refs).and_then(|names| {
                Some((
                    HeaderName::try_from(HEADER_FIELDS_LEFT_OUT).ok()?,
                    HeaderValue::from_str(&names).ok()?,
                ))
            }) {
                extra_headers.push(left_out);
            }
            if table.columns().iter().any(|c| c.shown_once) {
                extra_headers.push((header::CACHE_CONTROL, HeaderValue::from_static("no-store")));
            }
            let wire_record = encode_row_for_wire(table, res.record);
            json_response(StatusCode::OK, wire_record, extra_headers)
        }
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

async fn handle_get_list(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let mut props = match auth_for(state, headers, qp.clone(), Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };

    // A limit of 0 is the default one; `new PositiveNumber(...)` refuses a negative skip or
    // limit, then `getList` a limit over the most a list holds.
    let skip = list_param(&qp, &body, "skip", 0);
    let limit = list_param(&qp, &body, "limit", i64::from(DEFAULT_LIMIT));
    if skip < 0 || limit < 0 {
        return error_response(
            &DbError::BadData("positiveNumber cannot be less than 0".to_string()),
            req_id.as_deref(),
        );
    }
    if limit > i64::from(LIMIT_PER_PROJECT) {
        return error_response(
            &DbError::BadData(format!("Limit should be less than {LIMIT_PER_PROJECT}")),
            req_id.as_deref(),
        );
    }
    let pagination = PaginationQuery {
        skip: skip.unsigned_abs(),
        limit: limit as u32,
    };

    let count_up_to = match parse_count_up_to(&qp, &body) {
        Ok(c) => c,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let count_cap =
        count_up_to.map(|c| c.max(pagination.skip.saturating_add(u64::from(pagination.limit))));

    let query = body
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // A request that names no columns selects none (Node's BaseAPI reads its select as `{}`):
    // the read answers each record's `_id`, and a table's hooks add what they read to it.
    let mut select = Some(selected_columns(&body));
    let sort = body.get("sort").and_then(Value::as_object).cloned();
    let sort_keys = extract_sort_keys(&raw_body);

    let readable_only = parse_bool_param(&qp, &body, "readableColumnsOnly");
    if readable_only {
        if let Some(ref sel) = select {
            select = Some(
                state
                    .service
                    .rbac()
                    .without_unreadable_columns(table, sel, &props),
            );
        }
    }

    let skip_count = parse_bool_param(&qp, &body, "skipCount");
    props.use_read_replica = ReadReplicaRouter::reads_lists_from_replica(table.table_name);

    let mut find_by = FindBy::new(query.clone(), props.clone());
    find_by.select = select;
    find_by.sort = sort;
    find_by.sort_keys = sort_keys;
    find_by.skip = pagination.skip;
    find_by.limit = pagination.limit;

    let (list_res, count_res) = if skip_count {
        let lr = state.service.find_with(table, find_by).await;
        (
            lr,
            Ok(ou_db_pg::CountResult {
                count: 0,
                is_capped: false,
            }),
        )
    } else {
        let mut count_props = props.clone();
        count_props.use_read_replica = true;
        tokio::join!(
            state.service.find_with(table, find_by),
            state
                .service
                .count_by(table, query, count_cap, &count_props, false)
        )
    };

    let list = match list_res {
        Ok(l) => l,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let count = match count_res {
        Ok(c) => c,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };

    if qp.get("output-type").is_some_and(|v| v == "csv") {
        return csv_response(render_rows_as_csv(&list.rows));
    }

    // The skip and limit the list was read with. (Node's `Response.sendJsonArrayResponse` reads
    // them again from the query string alone, so a list paged by its body says skip 0 and
    // limit 10 there, whatever it served; this says what it served.)
    let wire_rows: Vec<_> = list
        .rows
        .into_iter()
        .map(|row| encode_row_for_wire(table, row))
        .collect();
    let envelope = ListData::new(wire_rows, count.count, pagination.skip, pagination.limit)
        .with_count_capped(count.is_capped);
    json_response(StatusCode::OK, envelope, Vec::new())
}

async fn handle_count(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let mut props = match auth_for(state, headers, qp, Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    props.use_read_replica = true;
    let query = body
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    match state
        .service
        .count_by(table, query, None, &props, false)
        .await
    {
        Ok(res) => json_response(StatusCode::OK, json!({ "count": res.count }), Vec::new()),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

async fn handle_count_by_group(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let mut props = match auth_for(state, headers, qp, Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    props.use_read_replica = true;
    let query = body
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let Some(group_arr) = body.get("groupBy").and_then(Value::as_array) else {
        return error_response(
            &DbError::BadData(
                "A grouped count requires a 'groupBy' array of 1 to 3 column names.".to_string(),
            ),
            req_id.as_deref(),
        );
    };
    let mut group_by = Vec::with_capacity(group_arr.len());
    for item in group_arr {
        let Some(s) = item.as_str() else {
            return error_response(
                &DbError::BadData("Each groupBy entry must be a string column name.".to_string()),
                req_id.as_deref(),
            );
        };
        group_by.push(s.to_string());
    }

    match state
        .service
        .count_by_group(table, query, &group_by, &props, false)
        .await
    {
        Ok(res) => json_response(StatusCode::OK, res, Vec::new()),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

/// Parses the `{id}` path segment of a CRUD item route.
///
/// Axum's `matchit` matches an empty segment (`POST /api/label//get-item`) with `id_param == ""`,
/// whereas Express's `/:id/get-item` never matches an empty segment and falls through to `404`.
/// Crossplane/Upjet relies on that `404` when observing a new resource before its external name
/// exists, so an empty `{id}` returns `NotFound` while non-empty malformed IDs return `BadData`.
fn parse_route_id(table: &PgTableDescriptor, id_param: &str) -> Result<Uuid, DbError> {
    if id_param.is_empty() {
        return Err(DbError::NotFound(format!(
            "{} not found.",
            table.singular_name
        )));
    }
    validate_uuid(id_param)
}

async fn handle_get_item(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let id = match parse_route_id(table, &id_param) {
        Ok(u) => u,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let mut props = match auth_for(state, headers, qp.clone(), Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    // As a list's (see there).
    let mut select = Some(selected_columns(&body));
    if parse_bool_param(&qp, &body, "readableColumnsOnly") {
        if let Some(ref sel) = select {
            select = Some(
                state
                    .service
                    .rbac()
                    .without_unreadable_columns(table, sel, &props),
            );
        }
    }
    props.use_read_replica = ReadReplicaRouter::reads_lists_from_replica(table.table_name);

    match state
        .service
        .find_one_by_id(table, id, select.as_ref(), &props)
        .await
    {
        Ok(Some(item)) => {
            json_response(StatusCode::OK, encode_row_for_wire(table, item), Vec::new())
        }
        Ok(None) => error_response(
            &DbError::NotFound(format!("{} not found.", table.singular_name)),
            req_id.as_deref(),
        ),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

async fn handle_update_item(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let id = match parse_route_id(table, &id_param) {
        Ok(u) => u,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let props = match auth_for(state, headers, qp, Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };

    let data_ref = body.get("data").and_then(Value::as_object);
    let list_changes = match parse_list_changes(table, &body, data_ref) {
        Ok(lc) => lc,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };

    let mut data = match body.get("data") {
        None if list_changes.is_some() => Map::new(),
        Some(Value::Object(obj)) => obj.clone(),
        _ => {
            return error_response(
                &DbError::BadData(
                    "Invalid request body. The update payload should be an object of the form { \"data\": { ...fields to update... } }."
                        .to_string(),
                ),
                req_id.as_deref(),
            )
        }
    };
    // Node's BaseAPI.updateItem (`readCrudUpdateData`) strips immutable identity/timestamp
    // fields that ModelForm includes when submitting an edit dialog.
    data.remove("_id");
    data.remove("id");
    data.remove("createdAt");
    data.remove("updatedAt");

    if data.is_empty() && list_changes.is_none() {
        return error_response(
            &DbError::BadData(
                "No fields to update. Please include at least one field to update in \"data\" or list changes."
                    .to_string(),
            ),
            req_id.as_deref(),
        );
    }

    let mut update_by = UpdateBy::by_id(id, data, props.clone());
    update_by.list_changes = list_changes;
    // What the request sends beside the change, never what a hook keeps between its stages.
    if let Some(misc) = body.get("miscDataProps").and_then(Value::as_object) {
        update_by.misc_data_props = request_misc_data_props(misc);
    }

    match state.service.update_by(table, update_by).await {
        Ok(0) => {
            let err = state
                .service
                .get_unwritten_by_id_error(table, id, &props, DatabaseRequestType::Update)
                .await;
            error_response(&err, req_id.as_deref())
        }
        Ok(_) => json_response(StatusCode::OK, json!({}), Vec::new()),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

async fn handle_delete_item(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let id = match parse_route_id(table, &id_param) {
        Ok(u) => u,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    // What the request sends beside the delete, never what a hook keeps between its stages.
    let misc_data_props = body
        .get("miscDataProps")
        .and_then(Value::as_object)
        .map(request_misc_data_props);
    let props = match auth_for(state, headers, qp, Some(body)).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };

    let mut delete_by = DeleteBy::by_id(id, props.clone());
    if let Some(misc) = misc_data_props {
        delete_by.misc_data_props = misc;
    }

    match state.service.delete_by(table, delete_by).await {
        Ok(0) => {
            let err = state
                .service
                .get_unwritten_by_id_error(table, id, &props, DatabaseRequestType::Delete)
                .await;
            error_response(&err, req_id.as_deref())
        }
        Ok(_) => json_response(StatusCode::OK, json!({}), Vec::new()),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

async fn handle_markdown_files(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Response {
    let req_id = extract_request_id(&headers);
    let props = match auth_for(state, headers, qp, None).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    // `CommonAPI.assertCredentialsPresent`, in the route.
    if props.is_anonymous() {
        return error_response(
            &DbError::NotAuthenticated(AUTHENTICATION_REQUIRED_MESSAGE.to_string()),
            req_id.as_deref(),
        );
    }
    let Ok(id) = validate_uuid(&id_param) else {
        return error_response(
            &DbError::NotFound(format!("{} not found.", table.singular_name)),
            req_id.as_deref(),
        );
    };

    let mut md_select = Map::new();
    md_select.insert("_id".to_string(), Value::Bool(true));
    if let Some(tenant_col) = table.tenant_column {
        md_select.insert(tenant_col.to_string(), Value::Bool(true));
    }
    for col in table.columns() {
        if col.column_type == Some("Markdown") {
            md_select.insert(col.name.to_string(), Value::Bool(true));
        }
    }
    let readable_select = state
        .service
        .rbac()
        .without_unreadable_columns(table, &md_select, &props);

    let record = match state
        .service
        .find_one_by_id(table, id, Some(&readable_select), &props)
        .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return error_response(
                &DbError::NotFound(format!("{} not found.", table.singular_name)),
                req_id.as_deref(),
            )
        }
        Err(e) => return error_response(&e, req_id.as_deref()),
    };

    let mut resolve_props = props;
    if resolve_props.tenant_id.is_none() {
        if let Some(tenant_col) = table.tenant_column {
            let record_tenant = record
                .get(tenant_col)
                .and_then(|v| {
                    v.as_str()
                        .or_else(|| v.get("_id").and_then(Value::as_str))
                        .or_else(|| v.get("value").and_then(Value::as_str))
                })
                .and_then(|s| Uuid::parse_str(s).ok())
                .map(|u| u.to_string());
            resolve_props.tenant_id = record_tenant;
        }
    }

    let mut tokens = Vec::new();
    for col in table.columns() {
        if col.column_type != Some("Markdown") {
            continue;
        }
        if let Some(md) = record.get(col.name).and_then(Value::as_str) {
            for tok in extract_inline_image_tokens(md) {
                if !tokens.contains(&tok) {
                    tokens.push(tok);
                }
            }
        }
    }

    let resolved = match &state.markdown_resolver {
        Some(resolver) => resolver.resolve_tokens(&tokens, &resolve_props).await,
        None => Ok((Vec::new(), tokens.clone())),
    };
    match resolved {
        Ok((files, left_out)) => json_response(
            StatusCode::OK,
            json!({ "files": files, "leftOut": left_out }),
            Vec::new(),
        ),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

/// `CommonAPI.assertTenantScoped`'s refusal of a request that names no project.
const PROJECT_ID_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// `RecordOwnershipRoute`'s refusal of a body that names no records in the shape it takes.
const RECORD_OWNERSHIP_IDS_MESSAGE: &str =
    "Name the records to ask about by their IDs: { \"ids\": [\"<record ID>\"] }.";

/// The most records one ask names: a list's page is never longer (`RecordOwnership.MAX_RECORDS`).
const RECORD_OWNERSHIP_MAX_RECORDS: usize = 200;

/// The ids a record-ownership request names, as `RecordOwnership.readRequestIds` reads them: each
/// a valid id, once, in lower case, at most [`RECORD_OWNERSHIP_MAX_RECORDS`] of them; text that is
/// no id is left out. `None` when the body names none in the shape it takes - `{ "ids": [...] }`,
/// each of them text.
fn record_ownership_ids(body: &Map<String, Value>) -> Option<Vec<Uuid>> {
    let mut ids: Vec<String> = Vec::new();
    for id in body.get("ids")?.as_array()? {
        let text = id.as_str()?.trim_matches(is_js_whitespace).to_lowercase();
        if crate::session_token::is_uuid_text(&text) && !ids.contains(&text) {
            ids.push(text);
        }
    }
    ids.truncate(RECORD_OWNERSHIP_MAX_RECORDS);
    ids.iter().map(|id| Uuid::parse_str(id).ok()).collect()
}

/// `Response.setNoCacheHeaders`: a record-ownership answer is never kept.
fn no_cache_headers() -> Vec<(HeaderName, HeaderValue)> {
    vec![
        (
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-cache, must-revalidate"),
        ),
        (header::PRAGMA, HeaderValue::from_static("no-cache")),
        (header::EXPIRES, HeaderValue::from_static("0")),
    ]
}

/// `POST /<record>/record-ownership` (`RecordOwnershipRoute`): `UserMiddleware`,
/// `requireUserAuthentication`, then the route, whose refusals reach the express error handler.
async fn handle_record_ownership(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let props = match auth_for(state, headers, qp, Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    if let Err(refusal) = require_user_authentication(&props) {
        return refusal_response(&refusal, req_id.as_deref());
    }
    // `CommonAPI.assertTenantScoped`: the records are asked about in the request's project.
    if props.tenant_id.is_none() {
        return error_response(
            &DbError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()),
            req_id.as_deref(),
        );
    }
    let Some(ids) = record_ownership_ids(&body) else {
        return error_response(
            &DbError::BadData(RECORD_OWNERSHIP_IDS_MESSAGE.to_string()),
            req_id.as_deref(),
        );
    };

    match read_record_ownership(&state.service, table, &ids, &props).await {
        Ok(answer) => json_response(StatusCode::OK, answer, no_cache_headers()),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

async fn handle_move_item(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let props = match auth_for(state, headers, qp, Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    if let Err(refusal) = require_user_authentication(&props) {
        return refusal_response(&refusal, req_id.as_deref());
    }
    if props.normalized_tenant_id().is_none() && !props.is_master_admin {
        return error_response(
            &DbError::BadData("A tenant/project ID is required to move a row.".to_string()),
            req_id.as_deref(),
        );
    }
    let id = match parse_route_id(table, &id_param) {
        Ok(u) => u,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let place_of_id = match body.get("placeOfId").and_then(Value::as_str) {
        Some(raw) => match validate_uuid(raw) {
            Ok(u) => u,
            Err(e) => return error_response(&e, req_id.as_deref()),
        },
        None => {
            return error_response(
                &DbError::BadData(
                    "Send placeOfId: the ID of the row whose place this row takes, as { \"placeOfId\": \"<id>\" }."
                        .to_string(),
                ),
                req_id.as_deref(),
            )
        }
    };

    match state
        .service
        .move_in_list(table, id, place_of_id, &props)
        .await
    {
        Ok(res) => json_response(StatusCode::OK, res.to_wire_json(), Vec::new()),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

fn check_may_manage_archivable(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let archive_patch: Map<String, Value> = [("isArchived".to_string(), Value::Bool(true))]
        .into_iter()
        .collect();
    let empty_q = Map::new();
    match state.service.rbac().check_query_permissions(
        table,
        &empty_q,
        None,
        None,
        props,
        DatabaseRequestType::Update,
        Some(&archive_patch),
    ) {
        Ok(_) => Ok(()),
        Err(update_err) => match state.service.rbac().check_query_permissions(
            table,
            &empty_q,
            None,
            None,
            props,
            DatabaseRequestType::Delete,
            None,
        ) {
            Ok(_) => Ok(()),
            Err(_) => Err(update_err),
        },
    }
}

async fn handle_archivable_usage_single(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let id = match parse_route_id(table, &id_param) {
        Ok(u) => u,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let props = match auth_for(state, headers, qp, Some(body)).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    if let Err(refusal) = require_user_authentication(&props) {
        return refusal_response(&refusal, req_id.as_deref());
    }
    let project_id = match props
        .normalized_tenant_id()
        .and_then(|t| Uuid::parse_str(&t).ok())
    {
        Some(pid) => pid,
        None => {
            return error_response(
                &DbError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()),
                req_id.as_deref(),
            )
        }
    };
    if let Err(e) = check_may_manage_archivable(state, table, &props) {
        return error_response(&e, req_id.as_deref());
    }

    let id_select: Map<String, Value> = [("_id".to_string(), Value::Bool(true))]
        .into_iter()
        .collect();
    match state
        .service
        .find_one_by_id(table, id, Some(&id_select), &props)
        .await
    {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error_response(
                &DbError::NotFound(format!("{} not found.", table.singular_name)),
                req_id.as_deref(),
            )
        }
        Err(e) => return error_response(&e, req_id.as_deref()),
    }

    let usage = match state.service.primary_pool() {
        Some(pool) => match count_single_usage(pool, table.table_name, id, project_id).await {
            Ok(items) => items,
            Err(e) => return error_response(&e, req_id.as_deref()),
        },
        None => Vec::new(),
    };
    json_response(
        StatusCode::OK,
        json!({ "usage": usage }),
        no_cache_headers(),
    )
}

async fn handle_archivable_usage_bulk(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let is_delete_purpose = body
        .get("purpose")
        .and_then(Value::as_str)
        .is_some_and(|p| p == "Delete");

    let raw_ids = body
        .get("ids")
        .or_else(|| body.get("valueIds"))
        .and_then(Value::as_array);
    let Some(raw_ids) = raw_ids.filter(|arr| !arr.is_empty()) else {
        return error_response(
            &DbError::BadData("ids should be a list of value ids.".to_string()),
            req_id.as_deref(),
        );
    };
    if raw_ids.len() > usize::try_from(LIMIT_PER_PROJECT).unwrap_or(1000) {
        return error_response(
            &DbError::BadData(format!(
                "Ask about at most {LIMIT_PER_PROJECT} values at once."
            )),
            req_id.as_deref(),
        );
    }

    let mut asked_ids: Vec<Uuid> = Vec::with_capacity(raw_ids.len());
    let mut seen: std::collections::HashSet<Uuid> = std::collections::HashSet::new();
    for entry in raw_ids {
        let Some(s) = entry.as_str() else {
            return error_response(
                &DbError::BadData("ids should be a list of value ids.".to_string()),
                req_id.as_deref(),
            );
        };
        let u = match validate_uuid(s) {
            Ok(u) => u,
            Err(e) => return error_response(&e, req_id.as_deref()),
        };
        if seen.insert(u) {
            asked_ids.push(u);
        }
    }

    let props = match auth_for(state, headers, qp, Some(body)).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    if let Err(refusal) = require_user_authentication(&props) {
        return refusal_response(&refusal, req_id.as_deref());
    }
    let project_id = match props
        .normalized_tenant_id()
        .and_then(|t| Uuid::parse_str(&t).ok())
    {
        Some(pid) => pid,
        None => {
            return error_response(
                &DbError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()),
                req_id.as_deref(),
            )
        }
    };
    if let Err(e) = check_may_manage_archivable(state, table, &props) {
        return error_response(&e, req_id.as_deref());
    }

    let mut q = Map::new();
    q.insert(
        "_id".to_string(),
        json!({
            "_type": "Includes",
            "value": asked_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
        }),
    );
    let id_select: Map<String, Value> = [("_id".to_string(), Value::Bool(true))]
        .into_iter()
        .collect();
    let readable = match state
        .service
        .find_by(
            table,
            q,
            Some(&id_select),
            None,
            0,
            u32::try_from(asked_ids.len()).unwrap_or(LIMIT_PER_PROJECT),
            &props,
            false,
        )
        .await
    {
        Ok(res) => res.rows,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };

    let readable_ids: Vec<Uuid> = readable
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .filter_map(|s| Uuid::parse_str(s).ok())
        .collect();
    if readable_ids.is_empty() {
        return error_response(
            &DbError::NotFound(format!("{} not found.", table.plural_name)),
            req_id.as_deref(),
        );
    }

    let answer = match state.service.primary_pool() {
        Some(pool) => match count_bulk_usage(
            pool,
            table.table_name,
            &readable_ids,
            project_id,
            is_delete_purpose,
        )
        .await
        {
            Ok(a) => a,
            Err(e) => return error_response(&e, req_id.as_deref()),
        },
        None => ArchivableValuesUsage {
            usage: Vec::new(),
            refused_value_ids: Vec::new(),
            refused_usage: Vec::new(),
        },
    };
    json_response(StatusCode::OK, answer, no_cache_headers())
}

/// Renders rows for `?output-type=csv` as Node's `JsonToCsv.ToCsv` does (json2csv 5): the first
/// row's fields are the columns, each named in double quotes; a string goes in double quotes (its
/// own doubled), with a `'` before one that starts with `=`, `+`, `-`, `@`, a tab or a carriage
/// return, so a spreadsheet does not run it as a formula; a number or boolean goes bare; `null`
/// or a missing field is empty; anything else is its JSON in double quotes; a row with nothing in
/// any column is left out; lines end in `\n`, the last one bare.
///
/// An empty list is an empty CSV, where `JsonToCsv` throws (a 500): a list with nothing in it
/// is nothing to export, not a failure. The columns come in the rows' key order, which
/// `serde_json` keeps sorted where Node keeps the model's; and as no column name holds a `.` or
/// a `[`, json2csv's path lookup for such a name is not needed.
pub fn render_rows_as_csv(rows: &[Map<String, Value>]) -> String {
    let Some(first) = rows.first() else {
        return String::new();
    };
    let columns: Vec<&String> = first.keys().collect();
    let header = columns
        .iter()
        .map(|column| csv_quoted(column))
        .collect::<Vec<_>>()
        .join(",");
    let lines: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let cells: Vec<Option<String>> = columns
                .iter()
                .map(|column| csv_cell(row.get(*column)))
                .collect();
            cells.iter().any(Option::is_some).then(|| {
                cells
                    .into_iter()
                    .map(Option::unwrap_or_default)
                    .collect::<Vec<_>>()
                    .join(",")
            })
        })
        .collect();
    let body = lines.join("\n");
    if header.is_empty() || body.is_empty() {
        format!("{header}{body}")
    } else {
        format!("{header}\n{body}")
    }
}

/// One cell as json2csv writes it, after OneUptime's formula guard (`sanitizeCsvRow`); `None`
/// when there is nothing in it.
fn csv_cell(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(js_number_to_string(n)),
        Value::String(s) if s.starts_with(['=', '+', '-', '@', '\t', '\r']) => {
            Some(csv_quoted(&format!("'{s}")))
        }
        Value::String(s) => Some(csv_quoted(s)),
        other => Some(csv_quoted(&other.to_string())),
    }
}

fn csv_quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{
        InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
        HEADER_MCP_DELEGATION,
    };
    use axum::body::Body;
    use http::{Method, Request};
    use http_body_util::BodyExt as _;
    use ou_db_pg::{
        InMemoryPgExecutor, PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
        UserTenantAccessPermission,
    };
    use tower::ServiceExt as _;

    const P1: &str = "11111111-1111-4111-8111-111111111111";
    const P2: &str = "22222222-2222-4222-8222-222222222222";
    const U1: &str = "33333333-3333-4333-8333-333333333333";
    const K1: &str = "44444444-4444-4444-8444-444444444444";
    const MK: &str = "55555555-5555-4555-8555-555555555555";
    const T1: &str = "66666666-6666-4666-8666-666666666666";
    const L1: &str = "77777777-7777-4777-8777-777777777777";
    const L2: &str = "88888888-8888-4888-8888-888888888888";

    #[test]
    fn a_request_s_misc_data_keeps_its_own_keys_and_never_a_hook_s() {
        let sent = json!({
            "ownerUsers": [{"_id": U1}],
            "notifySubscribersOfIncidentCreatedOnPublish": true,
            "__ou_subscriber_update_notification_cols": {"title": "x"},
            "__incidentRoleChange": {},
            "_id": "one underscore is not a hook's",
        });
        let Some(sent) = sent.as_object() else {
            return;
        };
        let handed = request_misc_data_props(sent);
        let mut keys: Vec<&str> = handed.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "_id",
                "notifySubscribersOfIncidentCreatedOnPublish",
                "ownerUsers"
            ]
        );
        assert_eq!(handed.get("ownerUsers"), sent.get("ownerUsers"));
        assert!(request_misc_data_props(&Map::new()).is_empty());
    }

    struct StubMarkdownResolver;

    #[async_trait]
    impl MarkdownFilesResolver for StubMarkdownResolver {
        async fn resolve_tokens(
            &self,
            tokens: &[String],
            _props: &InteractionProps,
        ) -> Result<(Vec<MarkdownFileEntry>, Vec<String>), DbError> {
            let mut found = Vec::new();
            let mut left = Vec::new();
            if tokens.iter().any(|t| t.starts_with("ee")) {
                return Err(DbError::ServiceUnavailable(
                    "The file store is restarting.".into(),
                ));
            }
            for t in tokens {
                if t.starts_with("aa") {
                    found.push(MarkdownFileEntry {
                        token: t.clone(),
                        name: "diagram.png".into(),
                        content_type: "image/png".into(),
                        data_base64: "iVBORw0KGgo=".into(),
                    });
                } else {
                    left.push(t.clone());
                }
            }
            Ok((found, left))
        }
    }

    async fn send_req(
        app: &Router,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let mut builder = Request::builder().method(method).uri(uri);
        for &(k, v) in headers {
            builder = builder.header(k, v);
        }
        let req_body = match body {
            Some(v) => Body::from(serde_json::to_vec(&v)?),
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(builder.body(req_body)?).await?;
        let status = resp.status();
        let resp_headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
        Ok((status, resp_headers, bytes))
    }

    struct TestApp {
        app: Router,
        summary: MountedRouteSummary,
        exec: Arc<InMemoryPgExecutor>,
        auth: Arc<InMemoryAuthResolver>,
    }

    fn build_test_app() -> Result<TestApp, Box<dyn std::error::Error>> {
        build_test_app_on(Arc::new(InMemoryPgExecutor::new()), HashMap::new())
    }

    fn build_test_app_on(
        exec: Arc<InMemoryPgExecutor>,
        hooks: HashMap<&'static str, Arc<dyn PgHooks>>,
    ) -> Result<TestApp, Box<dyn std::error::Error>> {
        let auth = Arc::new(InMemoryAuthResolver::new("test-secret"));
        auth.add_project(ProjectAuthState {
            project_id: P1.into(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.add_project(ProjectAuthState {
            project_id: P2.into(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_master_api_key(Uuid::parse_str(MK)?, Some(U1.into()));
        auth.add_project_api_key(
            Uuid::parse_str(K1)?,
            P1,
            "99999999-9999-4999-8999-999999999999",
            "Owner Key",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        auth.set_user_global_permissions(
            U1,
            UserGlobalAccessPermission {
                project_ids: vec![P1.into(), P2.into()],
                global_permissions: vec!["CurrentUser".into()],
            },
        );
        auth.set_user_tenant_permissions(
            U1,
            P1,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            vec![T1.into()],
        );
        auth.add_mcp_token(
            "mcp-ro",
            McpDelegationClaims {
                grant_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into(),
                client_id: "mcp-cli".into(),
                client_name: "MCP Client".into(),
                user_id: U1.into(),
                project_id: P1.into(),
                can_write: false,
            },
        );

        let cfg = BaseApiConfig {
            executor: exec.clone(),
            auth_resolver: auth.clone(),
            service_config: PgServiceConfig::default(),
            hooks,
            markdown_files_resolver: Some(Arc::new(StubMarkdownResolver)),
            mount_prefix: "/api".to_string(),
        };
        let _ = format!("{cfg:?}");
        let (app, summary) = BaseApiRouter::build_with_summary(cfg);
        Ok(TestApp {
            app,
            summary,
            exec,
            auth,
        })
    }

    #[tokio::test]
    async fn mounts_all_654_crud_models_and_exercises_every_http_route(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let TestApp {
            app,
            summary,
            exec,
            auth,
        } = build_test_app()?;
        // The labels the incidents name are the project's own: Rust CRUD, as Node's, refuses
        // a label of no project or another.
        for label in [L1, L2] {
            let row = json!({"_id": label, "projectId": P1, "name": label});
            exec.seed_row("Label", row.as_object().cloned().ok_or("obj")?);
        }
        assert_eq!(summary.total_pg_models, 707);
        assert_eq!(summary.mounted_crud_models, 654);
        assert_eq!(summary.markdown_files_models, 73);
        assert!(summary.record_ownership_models >= 42);
        assert_eq!(summary.move_in_list_models, 45);

        let jwt = auth.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: Some("s-1".into()),
            is_master_admin: false,
            exp: Some(chrono::Utc::now().timestamp() + 3600),
        })?;
        let bearer = format!("Bearer {jwt}");
        let user_hdrs = [("authorization", bearer.as_str()), ("tenantid", P1)];

        // 1. POST /api/incident — prototype pollution stripped, retired/server-owned reported in X-OneUptime-Fields-Left-Out, Cache-Control: no-store
        let (st, hdrs, raw) = send_req(
            &app,
            Method::POST,
            "/api/incident",
            &user_hdrs,
            Some(json!({
                "__proto__": {"polluted": true},
                "data": {
                    "_id": "ignored-on-create",
                    "title": "API Latency, Spike \"Severe\"",
                    "description": "See ![img](/file/image/access-token/aa112233) and ![miss](/file/image/access-token/bb445566)",
                    "createdAt": "2020-01-01T00:00:00Z",
                    "deletedByUserId": U1,
                    "labels": [L1]
                }
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            hdrs.get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let left_out = hdrs
            .get("x-oneuptime-fields-left-out")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(left_out.contains("createdAt") && left_out.contains("deletedByUserId"));
        let created: Value = serde_json::from_slice(&raw)?;
        let inc_id = created["_id"].as_str().ok_or("inc_id")?.to_string();

        // 2. POST /api/incident/get-list (parallel find + count, countUpTo, skipCount, readableColumnsOnly, CSV)
        let (st, _, raw) = send_req(
            &app,
            Method::POST,
            "/api/incident/get-list?countUpTo=10",
            &user_hdrs,
            Some(json!({
                "select": {"title": true, "deletedByUserId": true},
                "limit": 10,
                "skip": 0
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let list_json: Value = serde_json::from_slice(&raw)?;
        assert_eq!(list_json["count"], json!(1));
        assert_eq!(list_json["data"][0]["deletedByUserId"], Value::Null);

        // POST /api/incident/get-list?output-type=csv&skipCount=true
        let (st, hdrs, raw) = send_req(
            &app,
            Method::POST,
            "/api/incident/get-list?output-type=csv&skipCount=true",
            &user_hdrs,
            Some(json!({"select": {"title": true}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert!(hdrs
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.starts_with("text/csv")));
        let csv = String::from_utf8(raw)?;
        assert!(csv.contains("\"API Latency, Spike \"\"Severe\"\"\""));

        // Invalid limit > 10_000 refused with 400
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            "/api/incident/get-list?limit=10001",
            &user_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // 3. POST /api/incident/count & POST /api/incident/count-by-group
        let (st, _, raw) = send_req(
            &app,
            Method::POST,
            "/api/incident/count",
            &user_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&raw)?["count"], json!(1));

        let (st, _, raw) = send_req(
            &app,
            Method::POST,
            "/api/incident/count-by-group",
            &user_hdrs,
            Some(json!({"groupBy": ["isVisibleOnStatusPage"]})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let cbg: Value = serde_json::from_slice(&raw)?;
        assert_eq!(cbg["hasMore"], json!(false));
        assert_eq!(cbg["groups"][0]["count"], json!(1));

        // 4. GET & POST /api/incident/{id}/get-item (200 found vs 404 missing)
        let (st, _, raw) = send_req(
            &app,
            Method::GET,
            &format!("/api/incident/{inc_id}/get-item"),
            &user_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&raw)?["_id"], json!(inc_id));

        let (st, _, _) = send_req(
            &app,
            Method::POST,
            &format!("/api/incident/{}/get-item", Uuid::new_v4()),
            &user_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // 5. Conditional: GET /api/incident/{id}/markdown-files (401 anonymous, 200 authenticated with files & leftOut)
        let (st, _, _) = send_req(
            &app,
            Method::GET,
            &format!("/api/incident/{inc_id}/markdown-files"),
            &[],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        let (st, _, raw) = send_req(
            &app,
            Method::POST,
            &format!("/api/incident/{inc_id}/markdown-files"),
            &user_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let md_json: Value = serde_json::from_slice(&raw)?;
        assert_eq!(md_json["files"][0]["token"], json!("aa112233"));
        assert_eq!(md_json["leftOut"], json!(["bb445566"]));

        // 6. Conditional: POST /api/incident/record-ownership
        exec.seed_row(
            "IncidentOwnerUser",
            json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": inc_id, "userId": U1})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        let (st, _, raw) = send_req(
            &app,
            Method::POST,
            "/api/incident/record-ownership",
            &user_hdrs,
            Some(json!({"ids": [inc_id]})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&raw)?["records"][&inc_id],
            json!({ "isOwnedByCaller": true, "teamIds": [] })
        );

        // 7. PUT /api/incident/{id} with ListChanges & POST /api/incident/{id}/update-item + 422 on MCP read-only
        let (st, _, _) = send_req(
            &app,
            Method::PUT,
            &format!("/api/incident/{inc_id}"),
            &user_hdrs,
            Some(json!({"addToList": {"labels": [L2]}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _, _) = send_req(
            &app,
            Method::POST,
            &format!("/api/incident/{inc_id}/update-item"),
            &[(HEADER_MCP_DELEGATION, "mcp-ro")],
            Some(json!({"data": {"title": "Blocked write"}})),
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

        // 8. Conditional: POST /api/status-page-group/{id}/move (MoveInList)
        let sp_id = Uuid::new_v4().to_string();
        // The status page the groups are of, the project's own.
        let page = json!({"_id": sp_id, "projectId": P1, "name": "Status", "slug": "status"});
        exec.seed_row("StatusPage", page.as_object().cloned().ok_or("obj")?);
        let (_, _, r1) = send_req(
            &app,
            Method::POST,
            "/api/status-page-group",
            &[("apikey", K1)],
            Some(json!({"data": {"name": "G1", "statusPageId": sp_id, "order": 1}})),
        )
        .await?;
        let (_, _, r2) = send_req(
            &app,
            Method::POST,
            "/api/status-page-group",
            &[("apikey", K1)],
            Some(json!({"data": {"name": "G2", "statusPageId": sp_id, "order": 2}})),
        )
        .await?;
        let g1_id = serde_json::from_slice::<Value>(&r1)?["_id"]
            .as_str()
            .ok_or("g1")?
            .to_string();
        let g2_id = serde_json::from_slice::<Value>(&r2)?["_id"]
            .as_str()
            .ok_or("g2")?
            .to_string();
        let (st, _, raw) = send_req(
            &app,
            Method::POST,
            &format!("/api/status-page-group/{g2_id}/move"),
            &[("apikey", K1)],
            Some(json!({"placeOfId": g1_id})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&raw)?["changedRows"][0]["_id"],
            json!(g2_id)
        );

        // 9. DELETE /api/incident/{id} -> 200 {}, second DELETE -> 404 NotFound
        let (st, _, _) = send_req(
            &app,
            Method::DELETE,
            &format!("/api/incident/{inc_id}"),
            &user_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _, _) = send_req(
            &app,
            Method::POST,
            &format!("/api/incident/{inc_id}/delete-item"),
            &user_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // 10. Viewer readableColumnsOnly=true strips secretToken on CodeRepository without 422
        auth.set_user_tenant_permissions(
            U1,
            P2,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("Viewer")],
                is_sso_sign_in_awaited: false,
            },
            vec![],
        );
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            "/api/code-repository/get-list?readableColumnsOnly=true",
            &[("authorization", bearer.as_str()), ("tenantid", P2)],
            Some(json!({"select": {"name": true, "secretToken": true}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        // 11. Label-scoped write refusal surfaces 422 when readable, 404 when unreadable
        let (_, _, new_inc_raw) = send_req(
            &app,
            Method::POST,
            "/api/incident",
            &[("apikey", K1)],
            Some(json!({"data": {"title": "Protected"}})),
        )
        .await?;
        let prot_id = serde_json::from_slice::<Value>(&new_inc_raw)?["_id"]
            .as_str()
            .ok_or("pid")?
            .to_string();
        let limited_key = Uuid::new_v4();
        auth.add_project_api_key(
            limited_key,
            P1,
            Uuid::new_v4().to_string(),
            "Limited Editor",
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ReadProjectIncident"),
                    UserPermission::allow("EditProjectIncident")
                        .with_scope(PermissionScope::Labels)
                        .with_labels([L1]),
                ],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        let (st, _, _) = send_req(
            &app,
            Method::PUT,
            &format!("/api/incident/{prot_id}"),
            &[("apikey", &limited_key.to_string())],
            Some(json!({"data": {"title": "No permission"}})),
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

        Ok(())
    }

    #[tokio::test]
    async fn base_api_error_envelopes_validation_hooks_and_default_resolvers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let auth = Arc::new(InMemoryAuthResolver::new("secret-2"));
        auth.add_project(ProjectAuthState {
            project_id: P1.into(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.add_project_api_key(
            Uuid::parse_str(K1)?,
            P1,
            Uuid::new_v4().to_string(),
            "Full Key",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        let mut hooks: HashMap<&'static str, Arc<dyn PgHooks>> = HashMap::new();
        hooks.insert("Incident", Arc::new(ou_db_pg::NoopPgHooks));

        // Build with BaseApiRouter::build and default NoopMarkdownFilesResolver
        let app = BaseApiRouter::build(BaseApiConfig {
            executor: exec.clone(),
            auth_resolver: auth.clone(),
            service_config: PgServiceConfig::default(),
            hooks,
            markdown_files_resolver: None,
            mount_prefix: String::new(),
        });
        let key_hdrs = [("apikey", K1), ("x-request-id", "abcdef12-9999")];

        // 1. Invalid JSON body & non-object JSON body -> 400
        let bad_json_req = Request::builder()
            .method(Method::POST)
            .uri("/incident")
            .header("apikey", K1)
            .body(Body::from("{broken-json"))?;
        let bad_resp = app.clone().oneshot(bad_json_req).await?;
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        let arr_body = send_req(
            &app,
            Method::POST,
            "/incident",
            &key_hdrs,
            Some(json!([1, 2])),
        )
        .await?;
        assert_eq!(arr_body.0, StatusCode::BAD_REQUEST);

        // Missing "data" wrapper on create & update -> 400; empty update data -> 400
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            "/incident",
            &key_hdrs,
            Some(json!({"title": "flat"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let fake_id = Uuid::new_v4().to_string();
        let (st, _, _) = send_req(
            &app,
            Method::PUT,
            &format!("/incident/{fake_id}"),
            &key_hdrs,
            Some(json!({"title": "flat"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = send_req(
            &app,
            Method::PUT,
            &format!("/incident/{fake_id}"),
            &key_hdrs,
            Some(json!({"data": {}})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Bad UUID on get-item / update / delete / move / markdown-files (404) / record-ownership (400)
        for (method, path) in [
            (Method::GET, "/incident/not-a-uuid/get-item"),
            (Method::PUT, "/incident/not-a-uuid"),
            (Method::DELETE, "/incident/not-a-uuid"),
            (Method::POST, "/status-page-group/not-a-uuid/move"),
        ] {
            let (st, _, _) = send_req(
                &app,
                method,
                path,
                &key_hdrs,
                Some(json!({"data": {"title": "x"}})),
            )
            .await?;
            assert_eq!(st, StatusCode::BAD_REQUEST);
        }
        let (st, _, _) = send_req(
            &app,
            Method::GET,
            "/incident/not-a-uuid/markdown-files",
            &key_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (st, _, _) = send_req(
            &app,
            Method::GET,
            &format!("/incident/{fake_id}/markdown-files"),
            &key_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Record ownership: a body that names no records in the shape the route takes is refused
        // in RecordOwnershipRoute's words; text that is no id is left out of the ask.
        for body in [
            json!({}),
            json!({"ids": null}),
            json!({"ids": "not a list"}),
            json!({"ids": [123]}),
            json!({"ids": [fake_id, null]}),
        ] {
            let (st, _, raw) = send_req(
                &app,
                Method::POST,
                "/incident/record-ownership",
                &key_hdrs,
                Some(body.clone()),
            )
            .await?;
            assert_eq!(
                (st, serde_json::from_slice::<Value>(&raw)?),
                (
                    StatusCode::BAD_REQUEST,
                    json!({ "error": RECORD_OWNERSHIP_IDS_MESSAGE })
                ),
                "{body}"
            );
        }
        let (st, hdrs, raw) = send_req(
            &app,
            Method::POST,
            "/incident/record-ownership",
            &key_hdrs,
            Some(json!({"ids": ["bad-uuid", "", fake_id.to_uppercase()]})),
        )
        .await?;
        let incident = pg_tables()
            .iter()
            .find(|table| table.table_name == "Incident")
            .ok_or("no Incident table")?;
        let tables: Vec<Value> = ou_db_pg::tables_owned_through(incident)
            .iter()
            .map(ou_db_pg::TableOwnedThrough::to_json)
            .collect();
        assert_eq!(
            (st, serde_json::from_slice::<Value>(&raw)?),
            (
                StatusCode::OK,
                json!({ "tableName": "Incident", "tables": tables, "records": {} })
            )
        );
        assert_eq!(
            hdrs.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static(
                "no-store, no-cache, must-revalidate"
            ))
        );
        assert_eq!(
            hdrs.get(header::PRAGMA),
            Some(&HeaderValue::from_static("no-cache"))
        );
        assert_eq!(
            hdrs.get(header::EXPIRES),
            Some(&HeaderValue::from_static("0"))
        );
        // A person asking in no project: CommonAPI.assertTenantScoped.
        let unscoped = auth.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: Some("s-unscoped".into()),
            is_master_admin: false,
            exp: Some(chrono::Utc::now().timestamp() + 3600),
        })?;
        let unscoped = format!("Bearer {unscoped}");
        let (st, _, raw) = send_req(
            &app,
            Method::POST,
            "/incident/record-ownership",
            &[("authorization", unscoped.as_str())],
            Some(json!({"ids": [fake_id]})),
        )
        .await?;
        assert_eq!(
            (st, serde_json::from_slice::<Value>(&raw)?),
            (
                StatusCode::BAD_REQUEST,
                json!({ "error": PROJECT_ID_REQUIRED_MESSAGE })
            )
        );
        // Asked by no one: requireUserAuthentication answers it.
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            "/incident/record-ownership",
            &[],
            Some(json!({"ids": [fake_id]})),
        )
        .await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // List pagination & countUpTo & countByGroup validation errors
        let (st, _, _) = send_req(
            &app,
            Method::GET,
            "/incident/get-list?skip=-1",
            &key_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = send_req(
            &app,
            Method::GET,
            "/incident/get-list?countUpTo=0",
            &key_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            "/incident/count-by-group",
            &key_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            "/incident/count-by-group",
            &key_hdrs,
            Some(json!({"groupBy": [123]})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // MoveInList anonymous (401), tenantless (400), missing placeOfId (400), bad placeOfId (400)
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            &format!("/status-page-group/{fake_id}/move"),
            &[],
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let u_jwt = auth.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let bearer = format!("Bearer {u_jwt}");
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            &format!("/status-page-group/{fake_id}/move"),
            &[("authorization", bearer.as_str())],
            Some(json!({"placeOfId": fake_id})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            &format!("/status-page-group/{fake_id}/move"),
            &key_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            &format!("/status-page-group/{fake_id}/move"),
            &key_hdrs,
            Some(json!({"placeOfId": "bad"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // NoopMarkdownFilesResolver returns extracted tokens in leftOut + readableColumnsOnly on get-item
        let (_, _, created_raw) = send_req(
            &app,
            Method::POST,
            "/incident",
            &key_hdrs,
            Some(json!({"data": {"title": "MD test", "description": "img /file/image/access-token/deadbeef"}})),
        )
        .await?;
        let inc_id = serde_json::from_slice::<Value>(&created_raw)?["_id"]
            .as_str()
            .ok_or("id")?
            .to_string();
        let (st, _, md_raw) = send_req(
            &app,
            Method::GET,
            &format!("/incident/{inc_id}/markdown-files"),
            &key_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&md_raw)?["leftOut"],
            json!(["deadbeef"])
        );
        let (st, _, _) = send_req(
            &app,
            Method::POST,
            &format!("/incident/{inc_id}/get-item?readableColumnsOnly=true"),
            &key_hdrs,
            Some(json!({"select": {"title": true}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        // 5xx error envelope attaches 8-hex X-Request-Id reference
        exec.inject_next_driver_error(ou_db_pg::PgDriverErrorInfo {
            code: Some("XX000".into()),
            message: "internal pg failure".into(),
            ..ou_db_pg::PgDriverErrorInfo::default()
        });
        let (st, _, err_raw) = send_req(
            &app,
            Method::POST,
            "/incident/count",
            &key_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            serde_json::from_slice::<Value>(&err_raw)?["reference"],
            json!("abcdef12")
        );

        // CSV helper with empty slice & mixed value types
        assert_eq!(render_rows_as_csv(&[]), "");
        let csv_rows = vec![json!({"a": 1, "b": true, "c": null, "d": {"k": "v"}})
            .as_object()
            .cloned()
            .ok_or("obj")?];
        assert_eq!(
            render_rows_as_csv(&csv_rows),
            "\"a\",\"b\",\"c\",\"d\"\n1,true,,\"{\"\"k\"\":\"\"v\"\"}\""
        );

        // BaseApiState Debug impl + 503 Retry-After header emission via error_response
        let debug_state = BaseApiState {
            service: Arc::new(PgService::new(exec.clone(), PgServiceConfig::default())),
            auth_resolver: auth.clone(),
            markdown_resolver: Some(Arc::new(NoopMarkdownFilesResolver)),
            create_gate: None,
        };
        assert!(format!("{debug_state:?}").contains("BaseApiState"));
        let resp_503 = error_response(
            &DbError::ServiceUnavailable("restarting".into()),
            Some("abcdef12"),
        );
        assert_eq!(resp_503.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            resp_503
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("5")
        );

        // markdown-files find_one_by_id error (authenticated key with zero Incident read permission -> 422)
        let no_read_key = Uuid::new_v4();
        auth.add_project_api_key(
            no_read_key,
            P1,
            Uuid::new_v4().to_string(),
            "NoRead",
            UserTenantAccessPermission::default(),
            false,
        );
        let nr_hdrs = [("apikey", no_read_key.to_string())];
        let (st, _, _) = send_req(
            &app,
            Method::GET,
            &format!("/incident/{inc_id}/markdown-files"),
            &[("apikey", nr_hdrs[0].1.as_str())],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

        Ok(())
    }

    /// A user of P1 owning every incident there, with the app serving them.
    async fn app_with_incidents(
        titles: &[&str],
    ) -> Result<(TestApp, Vec<(&'static str, String)>), Box<dyn std::error::Error>> {
        let test_app = build_test_app()?;
        let jwt = test_app.auth.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let headers = vec![
            ("authorization", format!("Bearer {jwt}")),
            ("tenantid", P1.to_string()),
        ];
        for title in titles {
            let (status, _, _) = send_req(
                &test_app.app,
                Method::POST,
                "/api/incident",
                &borrowed(&headers),
                Some(json!({"data": {"title": title}})),
            )
            .await?;
            assert_eq!(status, StatusCode::OK);
        }
        Ok((test_app, headers))
    }

    fn borrowed<'a>(headers: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
        headers.iter().map(|(k, v)| (*k, v.as_str())).collect()
    }

    /// POSTs `body` to `uri` and answers the status and the JSON answer.
    async fn post_json(
        app: &Router,
        uri: &str,
        headers: &[(&'static str, String)],
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let (status, _, raw) =
            send_req(app, Method::POST, uri, &borrowed(headers), Some(body)).await?;
        Ok((status, serde_json::from_slice(&raw)?))
    }

    #[tokio::test]
    async fn a_list_reads_skip_and_limit_as_base_api_get_list_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (test_app, headers) = app_with_incidents(&["one", "two", "three"]).await?;
        let app = &test_app.app;
        let rows = |answer: &Value| answer["data"].as_array().map_or(0, Vec::len);

        // `parseInt(value, 10) || fallback`, query string first, and no `offset`.
        for (uri, body, skip, limit, served) in [
            ("/api/incident/get-list", json!({}), 0, 10, 3),
            ("/api/incident/get-list?limit=0", json!({}), 0, 10, 3),
            ("/api/incident/get-list?skip=1abc", json!({}), 1, 10, 2),
            ("/api/incident/get-list?skip=%201.9", json!({}), 1, 10, 2),
            (
                "/api/incident/get-list?skip=abc",
                json!({"skip": 2}),
                0,
                10,
                3,
            ),
            ("/api/incident/get-list?skip=", json!({"skip": 2}), 2, 10, 1),
            ("/api/incident/get-list", json!({"skip": "2"}), 2, 10, 1),
            ("/api/incident/get-list", json!({"limit": 1.9}), 0, 1, 1),
            ("/api/incident/get-list", json!({"limit": [2]}), 0, 2, 2),
            ("/api/incident/get-list", json!({"limit": true}), 0, 10, 3),
            ("/api/incident/get-list", json!({"skip": null}), 0, 10, 3),
            ("/api/incident/get-list", json!({"offset": 2}), 0, 10, 3),
            (
                "/api/incident/get-list?limit=10000",
                json!({}),
                0,
                10_000,
                3,
            ),
        ] {
            let (status, answer) = post_json(app, uri, &headers, body.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{uri} {body}");
            assert_eq!(answer["skip"], json!(skip), "{uri} {body}");
            assert_eq!(answer["limit"], json!(limit), "{uri} {body}");
            assert_eq!(rows(&answer), served, "{uri} {body}");
            assert_eq!(answer["count"], json!(3), "{uri} {body}");
        }

        for (uri, body, message) in [
            (
                "/api/incident/get-list?skip=-1",
                json!({}),
                "positiveNumber cannot be less than 0",
            ),
            (
                "/api/incident/get-list",
                json!({"limit": -5}),
                "positiveNumber cannot be less than 0",
            ),
            (
                "/api/incident/get-list?limit=10001",
                json!({}),
                "Limit should be less than 10000",
            ),
        ] {
            let (status, answer) = post_json(app, uri, &headers, body.clone()).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} {body}");
            assert_eq!(answer["error"], json!(message), "{uri} {body}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_list_reads_count_up_to_as_base_api_does() -> Result<(), Box<dyn std::error::Error>> {
        let (test_app, headers) = app_with_incidents(&["one", "two", "three", "four"]).await?;
        let app = &test_app.app;

        // `Number(...)` of the value: a whole number of at least 1 caps the count (never below
        // skip + limit), and says so.
        for (uri, body, count, capped) in [
            (
                "/api/incident/get-list?countUpTo=2&limit=1",
                json!({}),
                2,
                true,
            ),
            (
                "/api/incident/get-list?countUpTo=%202%20&limit=1",
                json!({}),
                2,
                true,
            ),
            (
                "/api/incident/get-list?countUpTo=2e0&limit=1",
                json!({}),
                2,
                true,
            ),
            (
                "/api/incident/get-list?countUpTo=0x2&limit=1",
                json!({}),
                2,
                true,
            ),
            (
                "/api/incident/get-list?limit=1",
                json!({"countUpTo": 2.0}),
                2,
                true,
            ),
            (
                "/api/incident/get-list?limit=1",
                json!({"countUpTo": "2"}),
                2,
                true,
            ),
            (
                "/api/incident/get-list?limit=1",
                json!({"countUpTo": [2]}),
                2,
                true,
            ),
            (
                "/api/incident/get-list?countUpTo=2&limit=3",
                json!({}),
                3,
                true,
            ),
            ("/api/incident/get-list?countUpTo=10", json!({}), 4, false),
            // None at all: null, empty, or not sent.
            (
                "/api/incident/get-list?countUpTo=",
                json!({"countUpTo": 2}),
                4,
                false,
            ),
            (
                "/api/incident/get-list?limit=1",
                json!({"countUpTo": null}),
                4,
                false,
            ),
            (
                "/api/incident/get-list?limit=1",
                json!({"countUpTo": ""}),
                4,
                false,
            ),
            ("/api/incident/get-list?limit=1", json!({}), 4, false),
        ] {
            let (status, answer) = post_json(app, uri, &headers, body.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{uri} {body}");
            assert_eq!(answer["count"], json!(count), "{uri} {body}");
            assert_eq!(
                answer.get("isCountCapped").is_some(),
                capped,
                "{uri} {body}"
            );
        }

        for (uri, body) in [
            ("/api/incident/get-list?countUpTo=0", json!({})),
            ("/api/incident/get-list?countUpTo=%20%20", json!({})),
            ("/api/incident/get-list?countUpTo=1.5", json!({})),
            ("/api/incident/get-list?countUpTo=abc", json!({})),
            ("/api/incident/get-list?countUpTo=Infinity", json!({})),
            ("/api/incident/get-list", json!({"countUpTo": true})),
            (
                "/api/incident/get-list",
                json!({"countUpTo": 9_007_199_254_740_992_u64}),
            ),
            ("/api/incident/get-list", json!({"countUpTo": {"value": 2}})),
        ] {
            let (status, answer) = post_json(app, uri, &headers, body.clone()).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri} {body}");
            assert_eq!(answer["error"], json!(COUNT_UP_TO_MESSAGE), "{uri} {body}");
            assert!(COUNT_UP_TO_MESSAGE.ends_with("or leave it out to count every record."));
        }
        Ok(())
    }

    #[test]
    fn a_csv_export_is_written_as_json_to_csv_writes_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let row = |value: Value| value.as_object().cloned().ok_or("not an object");
        // What Node's JsonToCsv.ToCsv answers for the same rows (their keys sorted, as here).
        let rows = vec![
            row(json!({
                "_id": "a1", "arr": [1, "two"], "at": "@x", "big": 1e21, "comma": "a,b",
                "count": 3, "f": "=SUM(A1)", "neg": "-5", "nl": "l1\nl2", "none": null,
                "num": -2.5, "obj": {"_type": "ObjectID", "value": "x"}, "ok": true,
                "plus": "+1", "quote": "say \"hi\"", "tab": "\tx", "cr": "\rx"
            }))?,
            row(json!({"_id": "a2", "count": 0, "extra": "only in the second row"}))?,
            row(json!({"none": null}))?,
            row(json!({"other": "nothing in any column"}))?,
        ];
        assert_eq!(
            render_rows_as_csv(&rows),
            concat!(
                "\"_id\",\"arr\",\"at\",\"big\",\"comma\",\"count\",\"cr\",\"f\",\"neg\",\"nl\",",
                "\"none\",\"num\",\"obj\",\"ok\",\"plus\",\"quote\",\"tab\"\n",
                "\"a1\",\"[1,\"\"two\"\"]\",\"'@x\",1e+21,\"a,b\",3,\"'\rx\",\"'=SUM(A1)\",\"'-5\",",
                "\"l1\nl2\",,-2.5,\"{\"\"_type\"\":\"\"ObjectID\"\",\"\"value\"\":\"\"x\"\"}\",true,\"'+1\",",
                "\"say \"\"hi\"\"\",\"'\tx\"\n",
                "\"a2\",,,,,0,,,,,,,,,,,"
            )
        );
        // A row with no field at all is no column, and no line; nor is a row with nothing in it.
        assert_eq!(render_rows_as_csv(&[row(json!({}))?]), "");
        assert_eq!(
            render_rows_as_csv(&[row(json!({"a": "x"}))?, row(json!({"a": null}))?]),
            "\"a\"\n\"x\""
        );
        assert_eq!(render_rows_as_csv(&[row(json!({"a": null}))?]), "\"a\"");
        assert_eq!(
            render_rows_as_csv(&[row(json!({"a": ""}))?, row(json!({"a": false}))?]),
            "\"a\"\n\"\"\nfalse"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_csv_export_is_answered_as_node_answers_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let (test_app, headers) = app_with_incidents(&["=HYPERLINK(\"http://x\")"]).await?;
        let (status, answer_headers, raw) = send_req(
            &test_app.app,
            Method::POST,
            "/api/incident/get-list?output-type=csv&skipCount=true",
            &borrowed(&headers),
            Some(json!({"select": {"title": true}})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        for (name, value) in [
            ("content-type", "text/csv; charset=utf-8"),
            ("content-disposition", "attachment; filename=\"export.csv\""),
            ("x-content-type-options", "nosniff"),
            (
                "content-security-policy",
                "sandbox; default-src 'none'; frame-ancestors 'none'",
            ),
        ] {
            assert_eq!(
                answer_headers.get(name).and_then(|v| v.to_str().ok()),
                Some(value),
                "{name}"
            );
        }
        let csv = String::from_utf8(raw)?;
        assert!(csv.contains("\"'=HYPERLINK(\"\"http://x\"\")\""), "{csv}");

        // Only `csv`, as Node compares it, asks for one.
        let (status, answer_headers, _) = send_req(
            &test_app.app,
            Method::GET,
            "/api/incident/get-list?output-type=CSV&skipCount=true",
            &borrowed(&headers),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            answer_headers
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/json; charset=utf-8")
        );
        Ok(())
    }

    /// A driver error the in-memory executor answers its next call with: a statement timeout.
    fn timed_out() -> ou_db_pg::PgDriverErrorInfo {
        ou_db_pg::PgDriverErrorInfo {
            code: Some("57014".into()),
            message: "canceling statement due to statement timeout".into(),
            detail: None,
            table: None,
            constraint: None,
        }
    }

    /// Times out the read that follows a list's: its count.
    struct TimesOutTheCount(Arc<InMemoryPgExecutor>);

    #[async_trait]
    impl PgHooks for TimesOutTheCount {
        async fn on_find_success(
            &self,
            _table: &'static PgTableDescriptor,
            rows: Vec<ou_db_pg::PgRow>,
            _props: &InteractionProps,
        ) -> Result<Vec<ou_db_pg::PgRow>, DbError> {
            self.0.inject_next_driver_error(timed_out());
            Ok(rows)
        }
    }

    #[tokio::test]
    async fn every_route_answers_a_bad_body_a_bad_key_and_a_failed_statement(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (test_app, user) = app_with_incidents(&["one"]).await?;
        let app = &test_app.app;
        let id = Uuid::new_v4().to_string();
        let routes: Vec<(Method, String, Value)> = vec![
            (
                Method::POST,
                "/api/incident".into(),
                json!({"data": {"title": "t"}}),
            ),
            (Method::POST, "/api/incident/get-list".into(), json!({})),
            (Method::POST, "/api/incident/count".into(), json!({})),
            (
                Method::POST,
                "/api/incident/count-by-group".into(),
                json!({"groupBy": ["isVisibleOnStatusPage"]}),
            ),
            (
                Method::POST,
                format!("/api/incident/{id}/get-item"),
                json!({}),
            ),
            (
                Method::PUT,
                format!("/api/incident/{id}"),
                json!({"data": {"title": "t"}}),
            ),
            (Method::DELETE, format!("/api/incident/{id}"), json!({})),
            (
                Method::POST,
                "/api/incident/record-ownership".into(),
                json!({"ids": [id]}),
            ),
            (
                Method::POST,
                format!("/api/status-page-group/{id}/move"),
                json!({"placeOfId": Uuid::new_v4().to_string()}),
            ),
        ];

        for (method, uri, body) in &routes {
            // A body that is not JSON.
            let mut builder = Request::builder().method(method.clone()).uri(uri.as_str());
            for (name, value) in borrowed(&user) {
                builder = builder.header(name, value);
            }
            let answer = app
                .clone()
                .oneshot(builder.body(Body::from("{\"data\":"))?)
                .await?;
            assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{method} {uri}");
            let raw = answer.into_body().collect().await?.to_bytes();
            let message = serde_json::from_slice::<Value>(&raw)?["error"].clone();
            assert!(
                message
                    .as_str()
                    .is_some_and(|m| m.starts_with("Invalid JSON body: ")),
                "{method} {uri} {message}"
            );

            // A key that is no key.
            let (status, _, raw) = send_req(
                app,
                method.clone(),
                uri,
                &[("apikey", "not-a-key")],
                Some(body.clone()),
            )
            .await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri}");
            assert_eq!(
                serde_json::from_slice::<Value>(&raw)?["error"],
                json!("Invalid API Key"),
                "{method} {uri}"
            );

            // A statement that times out.
            test_app.exec.inject_next_driver_error(timed_out());
            let (status, _, raw) = send_req(
                app,
                method.clone(),
                uri,
                &[("apikey", K1)],
                Some(body.clone()),
            )
            .await?;
            assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{method} {uri}");
            assert_eq!(
                serde_json::from_slice::<Value>(&raw)?["error"],
                json!("Database query timed out."),
                "{method} {uri}"
            );
        }

        // The markdown files of a record: a bad key, then a statement that times out.
        let md = format!("/api/incident/{id}/markdown-files");
        let (status, _, _) =
            send_req(app, Method::GET, &md, &[("apikey", "not-a-key")], None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        test_app.exec.inject_next_driver_error(timed_out());
        let (status, _, _) = send_req(app, Method::GET, &md, &[("apikey", K1)], None).await?;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);

        // A list whose count times out after the list was read answers the count's failure.
        let exec = Arc::new(InMemoryPgExecutor::new());
        let mut hooks: HashMap<&'static str, Arc<dyn PgHooks>> = HashMap::new();
        hooks.insert("Incident", Arc::new(TimesOutTheCount(exec.clone())));
        let counted = build_test_app_on(exec, hooks)?;
        let (status, answer) = post_json(
            &counted.app,
            "/api/incident/get-list",
            &[("apikey", K1.to_string())],
            json!({}),
        )
        .await?;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(answer["error"], json!("Database query timed out."));
        Ok(())
    }

    #[tokio::test]
    async fn a_body_of_null_is_an_empty_one_and_a_bad_wire_value_is_refused(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (test_app, user) = app_with_incidents(&["one"]).await?;
        let (status, headers, raw) = send_req(
            &test_app.app,
            Method::POST,
            "/api/incident/count",
            &borrowed(&user),
            Some(Value::Null),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&raw)?["count"], json!(1));
        // Express's res.json type, sent once.
        let types: Vec<_> = headers.get_all(header::CONTENT_TYPE).iter().collect();
        assert_eq!(types, ["application/json; charset=utf-8"]);

        let (status, answer) = post_json(
            &test_app.app,
            "/api/incident/count",
            &user,
            json!({"query": {"title": {"_type": "Port", "value": 70000}}}),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            answer["error"],
            json!("Invalid wire payload: invalid wire payload for Port: port 70000 out of range 0..=65535")
        );

        // A body that is JSON, but not an object.
        let (status, answer) =
            post_json(&test_app.app, "/api/incident/count", &user, json!([1])).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            answer["error"],
            json!("Request body must be a JSON object.")
        );
        Ok(())
    }

    #[tokio::test]
    async fn readable_columns_only_without_a_select_reads_the_id(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (test_app, user) = app_with_incidents(&["one"]).await?;
        let (status, list) = post_json(
            &test_app.app,
            "/api/incident/get-list?readableColumnsOnly=true",
            &user,
            json!({}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let id = list["data"][0]["_id"]
            .as_str()
            .ok_or("no incident")?
            .to_string();
        assert_eq!(list["data"], json!([{ "_id": id }]));
        let (status, item) = post_json(
            &test_app.app,
            &format!("/api/incident/{id}/get-item"),
            &user,
            json!({"readableColumnsOnly": true}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(item, json!({ "_id": id }));

        // An update whose list changes are not an object is refused before anything is written.
        let (status, answer) = post_json(
            &test_app.app,
            &format!("/api/incident/{id}/update-item"),
            &user,
            json!({"addToList": "labels"}),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            answer["error"],
            json!(
                "addToList lists the entries of each list by its field, such as { \"labels\": [\"<label id>\"] }. Send an object."
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn markdown_files_name_each_file_once_and_pass_on_the_store_failing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (test_app, user) = app_with_incidents(&[]).await?;
        let mut ids = Vec::new();
        let shown = "![a](/file/image/access-token/aa0001)";
        for data in [
            // The same file in two of the record's Markdown columns.
            json!({"title": "t", "description": shown, "rootCause": shown}),
            json!({"title": "t", "description": "![e](/file/image/access-token/ee0001)"}),
        ] {
            let (status, created) = post_json(
                &test_app.app,
                "/api/incident",
                &user,
                json!({ "data": data }),
            )
            .await?;
            assert_eq!(status, StatusCode::OK);
            ids.push(created["_id"].as_str().ok_or("no id")?.to_string());
        }

        let (status, _, raw) = send_req(
            &test_app.app,
            Method::GET,
            &format!("/api/incident/{}/markdown-files", ids[0]),
            &borrowed(&user),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let files: Value = serde_json::from_slice(&raw)?;
        assert_eq!(files["files"].as_array().map(Vec::len), Some(1));
        assert_eq!(files["files"][0]["token"], json!("aa0001"));
        assert_eq!(files["leftOut"], json!([]));

        let (status, headers, _) = send_req(
            &test_app.app,
            Method::GET,
            &format!("/api/incident/{}/markdown-files", ids[1]),
            &borrowed(&user),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            headers
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("5")
        );
        Ok(())
    }

    #[tokio::test]
    async fn crud_responses_encode_typed_columns_in_wire_format_and_keep_csv_plain(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (test_app, user) = app_with_incidents(&[]).await?;

        // Create a Label: `_id` and `name` stay plain strings; `projectId`, `color`,
        // and `createdAt` carry OneUptime's `{ "_type", "value" }` envelopes.
        let (status, label) = post_json(
            &test_app.app,
            "/api/label",
            &user,
            json!({
                "data": {
                    "name": "Production",
                    "color": "#16a34a"
                }
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let label_id = label["_id"].as_str().ok_or("label _id")?.to_string();
        assert_eq!(label["name"], json!("Production"));
        assert_eq!(
            label["color"],
            json!({ "_type": "Color", "value": "#16a34a" })
        );
        assert_eq!(label["projectId"]["_type"], json!("ObjectID"));
        assert_eq!(label["createdAt"]["_type"], json!("DateTime"));

        // `get-item` matches Crossplane's `.color.value == "#16a34a"` contract.
        let (status, fetched) = post_json(
            &test_app.app,
            &format!("/api/label/{label_id}/get-item"),
            &user,
            json!({ "select": { "_id": true, "name": true, "color": true } }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fetched["_id"], json!(label_id));
        assert_eq!(
            fetched["color"],
            json!({ "_type": "Color", "value": "#16a34a" })
        );

        // `get-list` JSON wraps typed columns while `?output-type=csv` keeps bare scalars.
        let (status, list) = post_json(
            &test_app.app,
            "/api/label/get-list",
            &user,
            json!({ "select": { "_id": true, "name": true, "color": true } }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            list["data"][0]["color"],
            json!({ "_type": "Color", "value": "#16a34a" })
        );

        let (status, _, csv_bytes) = send_req(
            &test_app.app,
            Method::POST,
            "/api/label/get-list?output-type=csv",
            &borrowed(&user),
            Some(json!({ "select": { "name": true, "color": true } })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let csv_text = std::str::from_utf8(&csv_bytes)?;
        assert!(csv_text.contains("\"#16a34a\""), "csv={csv_text}");
        assert!(!csv_text.contains("\"_type\""), "csv={csv_text}");

        // `POST /api/api-key` sets `Cache-Control: no-store` for `shown_once` columns.
        let (status, headers, raw) = send_req(
            &test_app.app,
            Method::POST,
            "/api/api-key",
            &borrowed(&user),
            Some(json!({
                "data": {
                    "name": "CI Key",
                    "description": "E2E",
                    "expiresAt": "2027-12-14T00:00:00.000Z"
                }
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let created_key: Value = serde_json::from_slice(&raw)?;
        assert_eq!(created_key["projectId"]["_type"], json!("ObjectID"));
        assert_eq!(created_key["expiresAt"]["_type"], json!("DateTime"));
        assert_eq!(
            created_key["expiresAt"]["value"],
            json!("2027-12-14T00:00:00.000Z")
        );

        // Empty `{id}` path segment (`POST /api/label//get-item`, sent by Crossplane/Upjet when
        // observing a resource with no external-name yet) must return 404 (matching Express),
        // while a non-empty invalid UUID still returns 400 Bad Request.
        let (empty_status, _, _) = send_req(
            &test_app.app,
            Method::POST,
            "/api/label//get-item",
            &borrowed(&user),
            Some(json!({ "select": { "_id": true } })),
        )
        .await?;
        assert_eq!(empty_status, StatusCode::NOT_FOUND);

        let (invalid_status, _, _) = send_req(
            &test_app.app,
            Method::POST,
            "/api/label/not-a-uuid/get-item",
            &borrowed(&user),
            Some(json!({ "select": { "_id": true } })),
        )
        .await?;
        assert_eq!(invalid_status, StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[test]
    fn parse_sanitized_body_rejects_non_object_and_error_response_maps_all_db_errors() {
        let non_obj = parse_sanitized_body(&Bytes::from_static(b"[1, 2, 3]"));
        assert!(matches!(non_obj, Err(DbError::BadData(_))));

        for (err, want_status) in [
            (
                DbError::ReauthenticationRequired {
                    message: "confirm".to_string(),
                    purpose: "OwnSignIn".to_string(),
                },
                StatusCode::BAD_REQUEST,
            ),
            (
                DbError::NameTaken {
                    message: "name taken".to_string(),
                    key_columns: vec!["name".to_string()],
                    constraint: None,
                    taken_by: None,
                },
                StatusCode::BAD_REQUEST,
            ),
            (
                DbError::ValueTaken {
                    message: "value taken".to_string(),
                    field: Some("email".to_string()),
                    key_columns: vec!["email".to_string()],
                    constraint: None,
                    taken_by: None,
                },
                StatusCode::BAD_REQUEST,
            ),
            (
                DbError::Conflict("conflict".to_string()),
                StatusCode::CONFLICT,
            ),
            (
                DbError::Database("connection reset".to_string()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            let resp = error_response(&err, Some("req-123"));
            assert_eq!(resp.status(), want_status, "{err:?}");
        }
    }
}
