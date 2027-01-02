//! HTTP CRUD, list, count, markdown-files, ownership, move, and archivable-usage handlers.

use super::*;
use ou_config::{each_once, js_json};
use ou_db_pg::PgRow;
use ou_security::http_guards::{
    GzipBodyError, JsonElementLimit, RequestBodyLimit, SameOriginRequest,
};
use ou_security::request_body::BodyRefusal;
use ou_wire::{keys_as_written, WireError};
use std::cell::Cell;

/// Refuses a write that a browser signs with its cookies and whose body is of a type that a page of
/// any site may have it send unasked (`text/plain`, a form). Where the page is from is looked at
/// before, for every route (`ou_app::http::cookie_csrf_guard`).
fn check_cookie_write_csrf(headers: &HeaderMap, raw_body: &Bytes) -> Result<(), DbError> {
    if !raw_body.is_empty()
        && SameOriginRequest::is_csrf_simple_content_type(headers)
        && SameOriginRequest::is_cookie_authenticated_browser_request(headers)
    {
        return Err(DbError::BadData(
            "Request Content-Type must be application/json.".to_string(),
        ));
    }
    Ok(())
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
pub(super) fn request_misc_data_props(misc: &Map<String, Value>) -> Map<String, Value> {
    misc.iter()
        .filter(|(key, _)| !key.starts_with(HOOK_STATE_KEY_PREFIX))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

pub(super) fn parse_sanitized_body(bytes: &Bytes) -> Result<Map<String, Value>, DbError> {
    if bytes.is_empty() {
        return Ok(Map::new());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| DbError::BadData(BodyRefusal::NotJson.to_string()))?;
    sanitized(js_json::from_str(text))
}

/// [`parse_sanitized_body`] of a create in `table`: the bytes of a file are held as text from here
/// until the answer is written ([`ou_wire::held_bytes`]).
pub(super) fn parse_record_body(
    table: &PgTableDescriptor,
    bytes: &Bytes,
) -> Result<Map<String, Value>, DbError> {
    let has_files = table.columns().iter().any(|col| col.sql_type == "bytea");
    if !has_files || bytes.is_empty() {
        return parse_sanitized_body(bytes);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| DbError::BadData(BodyRefusal::NotJson.to_string()))?;
    // The body of a file may have a number for each of its bytes. Beside them it holds as many
    // values as any other.
    let limit = RequestBodyLimit::large().values;
    let read =
        read_holding_bytes(text.as_bytes(), limit).or_else(|refusal| {
            match js_json::readable(text.as_bytes()) {
                Some(fixed) => read_holding_bytes(fixed.as_bytes(), limit),
                None => Err(refusal),
            }
        });
    if read.as_ref().is_err_and(serde_json::Error::is_data) {
        let passed = JsonElementLimit::Values;
        let refusal = GzipBodyError::TooManyJsonValues { passed, limit };
        return Err(DbError::BadData(refusal.to_string()));
    }
    sanitized(read)
}

fn sanitized(read: serde_json::Result<Value>) -> Result<Map<String, Value>, DbError> {
    let mut raw = read.map_err(|_| DbError::BadData(BodyRefusal::NotJson.to_string()))?;
    read_whole_numbers(&mut raw);
    // Neither a body nor its record is a typed value: some of those are handed on as they came,
    // and with them whatever else the values in them hold.
    if let Value::Object(body) = &mut raw {
        body.remove("_type");
        if let Some(Value::Object(record)) = body.get_mut("data") {
            record.remove("_type");
        }
    }
    let wire = deserialize_value(&raw, false).map_err(|refused| {
        DbError::BadData(match refused {
            WireError::Filter(what_to_send) => what_to_send,
            other => format!("Invalid wire payload: {other}"),
        })
    })?;
    drop(raw);
    match serialize_value(wire) {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        _ => Err(DbError::BadData(
            "Request body must be a JSON object.".to_string(),
        )),
    }
}

/// The fields a read's `query`, `select` or `sort` (`part`) names, none when it names none
/// (`JSONFunctions.deserialize` of nothing is `{}`). A text or a list in its place names its
/// places, as JavaScript reads one: no record has a field `0`, so the read is refused, and not
/// answered as if it had asked for every record.
pub(super) fn named_fields(body: &Map<String, Value>, part: &str) -> Map<String, Value> {
    let first = match body.get(part) {
        Some(Value::Object(fields)) => return fields.clone(),
        Some(Value::Array(values)) => values.first().cloned(),
        Some(Value::String(text)) => text.chars().next().map(|c| json!(c.to_string())),
        _ => None,
    };
    first
        .map(|first| ("0".to_string(), first))
        .into_iter()
        .collect()
}

pub(super) fn json_response(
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
pub(super) fn csv_response(csv_text: String) -> Response {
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
    error_answer(err, ErrorField::Error, request_id)
}

fn error_answer(err: &DbError, field: ErrorField, request_id: Option<&str>) -> WireErrorResponse {
    match err {
        DbError::Database(detail) => {
            tracing::error!(
                request_id = request_id.unwrap_or(""),
                error = %detail,
                "a request failed in the database"
            );
            build_error_response(
                ExceptionCode::ServerException,
                "",
                field,
                None,
                request_id,
                None,
            )
        }
        other => other.to_wire_error(field, request_id),
    }
}

/// What `Response.sendErrorResponse` answers a refusal of `UserMiddleware` or
/// `McpDelegationAuthorization` with: the reason in `message`, beside what the exception adds.
/// A failure of the database's own is unexplained here too, where Node showed the driver's words.
pub fn middleware_error_answer(err: &DbError, request_id: Option<&str>) -> WireErrorResponse {
    error_answer(err, ErrorField::Message, request_id)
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

pub(super) fn fault_of_db_error(err: &DbError) -> (FaultClass, &'static str) {
    match err {
        // Bad data to the client, and a permission doing its work to whoever runs the server.
        DbError::BadData(_) if refused_column(err).is_some() => {
            (FaultClass::ExpectedDenial, "ColumnWriteRefusedException")
        }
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
        DbError::TooManyRequestsWithRetryAfter { .. } => {
            (FaultClass::ExpectedDenial, "TooManyRequestsException")
        }
        DbError::TooManyRequests(_) => (FaultClass::ExpectedDenial, "TooManyRequestsException"),
        DbError::Database(_) | DbError::DatabaseRefusal(_) | DbError::Failed(_) => {
            (FaultClass::CodeFault, "ServerException")
        }
        DbError::ServiceUnavailable(_) => {
            (FaultClass::Infrastructure, "ServiceUnavailableException")
        }
        DbError::QueryTimeout(_) => (FaultClass::Infrastructure, "QueryTimeoutException"),
    }
}

pub(super) fn wire_response_for_fault(err: &DbError, wire: WireErrorResponse) -> Response {
    let (class, error_type) = fault_of_db_error(err);
    fault_metrics::record_fault(class, error_type);
    let mut resp = wire_response(wire);
    resp.extensions_mut().insert(RecordedFault);
    resp
}

/// An error of the route's own, or of the service it asked: `next(err)`.
pub(super) fn error_response(err: &DbError, request_id: Option<&str>) -> Response {
    wire_response_for_fault(err, route_error_answer(err, request_id))
}

/// A refusal of the middleware the route runs behind, answered by whoever refused it.
pub(super) fn refusal_response(refusal: &AuthRefusal, request_id: Option<&str>) -> Response {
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
pub(super) fn require_user_authentication(props: &InteractionProps) -> Result<(), AuthRefusal> {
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

/// `auth_for`, for a read of `table`. One across the caller's projects is checked in each on its
/// own plan, which is read here where a plan holds the table (Node's `CallerPlan.withPlanFor`).
/// A project whose plan cannot be told is left out of the read.
async fn reader_of(
    state: &BaseApiState,
    table: &PgTableDescriptor,
    headers: HeaderMap,
    query_params: HashMap<String, String>,
    body: Map<String, Value>,
) -> Result<InteractionProps, AuthRefusal> {
    let headers_for_standing = headers.clone();
    let mut props = auth_for(state, headers, query_params, Some(body)).await?;
    if props.tenant_id.is_none()
        && !props.is_multi_tenant_request
        && !props.is_master_admin
        && ou_db_pg::RbacEngine::reads_as_oneself(table, &props)
    {
        if let (Some(user_id), Some(project_ids)) = (
            props.user_id.clone(),
            props
                .user_global_access_permission
                .as_ref()
                .map(|g| g.project_ids.clone()),
        ) {
            crate::auth::populate_across_projects_access(
                state.auth_resolver.as_ref(),
                &user_id,
                props.is_master_admin,
                &project_ids,
                &headers_for_standing,
                &mut props,
            )
            .await
            .map_err(AuthRefusal::by_middleware)?;
        }
    }
    let is_held = props.tenant_id.is_none()
        && !props.is_master_admin
        && (state.service.rbac()).is_held_to_a_plan(table, DatabaseRequestType::Read);
    let mut projects = Vec::new();
    if is_held {
        let mut seen = std::collections::HashSet::new();
        for (project, access) in &props.user_tenant_access_permission {
            if access.is_sso_sign_in_awaited {
                continue;
            }
            let normalized = project.trim().to_ascii_lowercase();
            if !normalized.is_empty() && seen.insert(normalized.clone()) {
                projects.push(normalized);
            }
        }
    }
    for project in projects {
        match state.auth_resolver.get_current_plan(&project).await {
            Ok(Some(plan)) => {
                props.project_plans.insert(project, plan);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "a read across projects leaves out one whose plan cannot be told");
            }
        }
    }
    Ok(props)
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

/// The page a list is asked for, by its query string (`qp`) or its body, as `BaseAPI.getList`
/// reads it. A limit of 0 is the default one; `new PositiveNumber(...)` refuses a negative skip or
/// limit, then `getList` a limit over the most a list holds.
pub fn page_asked(
    qp: &HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<PaginationQuery, DbError> {
    let skip = list_param(qp, body, "skip", 0);
    let limit = list_param(qp, body, "limit", i64::from(DEFAULT_LIMIT));
    if skip < 0 || limit < 0 {
        return Err(DbError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        ));
    }
    if limit > i64::from(LIMIT_PER_PROJECT) {
        return Err(DbError::BadData(format!(
            "Limit should be less than {LIMIT_PER_PROJECT}"
        )));
    }
    Ok(PaginationQuery {
        skip: skip.unsigned_abs(),
        limit: limit as u32,
    })
}

pub(super) fn parse_bool_param(
    qp: &HashMap<String, String>,
    body: &Map<String, Value>,
    key: &str,
) -> bool {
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
pub(super) const COUNT_UP_TO_MESSAGE: &str = "The list's countUpTo must be a whole number of at least 1. Send one, such as 10000, or leave it out to count every record.";

/// `BaseAPI.getCountUpTo`: the query string's `countUpTo` when it is there, else the body's;
/// none when it is `null` or empty; else `Number(...)` of it, which must be a safe integer of
/// at least 1 (`"1e3"`, `"0x10"` and `12.0` are; `"   "` is `0`, and is not).
pub(super) fn parse_count_up_to(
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

async fn assert_product_is_on(
    state: &BaseApiState,
    table: &PgTableDescriptor,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    if let Some(products) = state.service.server_products() {
        products.assert_record_table_is_on(table.table_name).await?;
    }
    Ok(())
}

pub(super) async fn handle_create(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    Peer(peer): Peer,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    if let Err(e) = check_cookie_write_csrf(&headers, &raw_body) {
        return error_response(&e, req_id.as_deref());
    }
    let body = match parse_record_body(table, &raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let gate_headers = state.create_gate.as_ref().map(|_| headers.clone());
    let props = match auth_for(state, headers, qp, Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    if let Err(e) = assert_product_is_on(state, table, &props).await {
        return error_response(&e, req_id.as_deref());
    }
    if let (Some(gate), Some(headers)) = (state.create_gate.as_ref(), gate_headers.as_ref()) {
        if let Err(refusal) = gate.before_create(table, &props, headers, peer).await {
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

    let told_of_it = state.tells_of_writes(&props).then(|| props.clone());
    let answer_props = props.clone();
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
            if let Some(props) = &told_of_it {
                let created = Written::Created(&res.record);
                extra_headers.extend(state.write_warning(table, created, props).await);
            }
            let answered = if answer_props.reads_everything() {
                answer_of_create_to_administrator(table, res.record)
            } else {
                answer_of_create_for_caller(table, res.record, &answer_props)
            };
            let wire_record = encode_row_for_wire(table, answered);
            json_response(
                StatusCode::OK,
                AsSent(&Value::Object(wire_record)),
                extra_headers,
            )
        }
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

/// A record of a list, dropped as soon as it is written: the answer takes the records' place in
/// memory, instead of standing beside them.
struct WrittenOnce {
    table: &'static PgTableDescriptor,
    row: Cell<Option<PgRow>>,
}

impl Serialize for WrittenOnce {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let row = self.row.take();
        let row = row.ok_or_else(|| serde::ser::Error::custom("the record was written before"))?;
        AsSent(&Value::Object(encode_row_for_wire(self.table, row))).serialize(serializer)
    }
}

pub(super) async fn handle_get_list(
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
    let mut props = match reader_of(state, table, headers, qp.clone(), body.clone()).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };

    let pagination = match page_asked(&qp, &body) {
        Ok(page) => page,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };

    let count_up_to = match parse_count_up_to(&qp, &body) {
        Ok(c) => c,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let count_cap =
        count_up_to.map(|c| c.max(pagination.skip.saturating_add(u64::from(pagination.limit))));

    let query = named_fields(&body, "query");
    // A request that names no columns selects none (Node's BaseAPI reads its select as `{}`):
    // the read answers each record's `_id`, and a table's hooks add what they read to it.
    let mut select = Some(named_fields(&body, "select"));
    let sort = Some(named_fields(&body, "sort")).filter(|sort| !sort.is_empty());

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
    find_by.sort_keys = Some(keys_as_written(&raw_body, &["sort"]));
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

    let mut list = match list_res {
        Ok(l) => l,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let count = match count_res {
        Ok(c) => c,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    state.before_send(table, &mut list.rows).await;

    if qp.get("output-type").is_some_and(|v| v == "csv") {
        return csv_response(render_rows_as_csv_for_table(table, &list.rows));
    }

    // The skip and limit the list was read with. (Node's `Response.sendJsonArrayResponse` reads
    // them again from the query string alone, so a list paged by its body says skip 0 and
    // limit 10 there, whatever it served; this says what it served.)
    let records = list.rows.into_iter().map(|row| WrittenOnce {
        table,
        row: Cell::new(Some(row)),
    });
    let envelope = ListData::new(
        records.collect(),
        count.count,
        pagination.skip,
        pagination.limit,
    )
    .with_count_capped(count.is_capped);
    json_response(StatusCode::OK, envelope, Vec::new())
}

pub(super) async fn handle_count(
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
    let mut props = match reader_of(state, table, headers, qp, body.clone()).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    props.use_read_replica = true;
    let query = named_fields(&body, "query");

    match state
        .service
        .count_by(table, query, None, &props, false)
        .await
    {
        Ok(res) => json_response(StatusCode::OK, json!({ "count": res.count }), Vec::new()),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

pub(super) async fn handle_count_by_group(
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
    let mut props = match reader_of(state, table, headers, qp, body.clone()).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    props.use_read_replica = true;
    let query = named_fields(&body, "query");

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
pub(super) fn parse_route_id(table: &PgTableDescriptor, id_param: &str) -> Result<Uuid, DbError> {
    if id_param.is_empty() {
        return Err(DbError::NotFound(format!(
            "{} not found.",
            table.singular_name
        )));
    }
    validate_uuid(id_param)
}

pub(super) async fn handle_get_item(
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
    let mut props = match reader_of(state, table, headers, qp.clone(), body.clone()).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    // As a list's (see there).
    let mut select = Some(named_fields(&body, "select"));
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
            let mut read = [item];
            state.before_send(table, &mut read).await;
            let [item] = read;
            let item = Value::Object(encode_row_for_wire(table, item));
            json_response(StatusCode::OK, AsSent(&item), Vec::new())
        }
        Ok(None) => error_response(
            &DbError::NotFound(format!("{} not found.", table.singular_name)),
            req_id.as_deref(),
        ),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

pub(super) async fn handle_update_item(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    AskedFrom(origin): AskedFrom,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    if let Err(e) = check_cookie_write_csrf(&headers, &raw_body) {
        return error_response(&e, req_id.as_deref());
    }
    let id = match parse_route_id(table, &id_param) {
        Ok(u) => u,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let body = match parse_sanitized_body(&raw_body) {
        Ok(b) => b,
        Err(e) => return error_response(&e, req_id.as_deref()),
    };
    let mut props = match auth_for(state, headers, qp, Some(body.clone())).await {
        Ok(p) => p,
        Err(e) => return refusal_response(&e, req_id.as_deref()),
    };
    props.request_origin = Some(origin);
    if let Err(e) = assert_product_is_on(state, table, &props).await {
        return error_response(&e, req_id.as_deref());
    }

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
        Ok(_) => {
            let none = Map::new();
            let fields = data_ref.unwrap_or(&none);
            let warning = state.write_warning(table, Written::Updated { id, fields }, &props);
            json_response(
                StatusCode::OK,
                json!({}),
                warning.await.into_iter().collect(),
            )
        }
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

pub(super) async fn handle_delete_item(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    if let Err(e) = check_cookie_write_csrf(&headers, &raw_body) {
        return error_response(&e, req_id.as_deref());
    }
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
    if let Err(e) = assert_product_is_on(state, table, &props).await {
        return error_response(&e, req_id.as_deref());
    }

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

/// `GET|POST /<record>/:id/markdown-files` (`BaseAPI.getMarkdownFiles`): the pictures the record's
/// Markdown shows, as the caller may have them. Who is asking comes first: an anonymous request is
/// answered 401, whatever the ID. Never kept: what comes back is the caller's.
pub(super) async fn handle_markdown_files(
    state: &BaseApiState,
    files: &dyn MarkdownFilesResolver,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Response {
    let req_id = extract_request_id(&headers);
    let props = match reader_of(state, table, headers, qp, Map::new()).await {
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
    let answer = match validate_uuid(&id_param) {
        Ok(id) => read_record_files(&state.service, files, table, id, &props).await,
        Err(_) => Err(record_not_found(table)),
    };
    match answer {
        Ok(answer) => json_response(StatusCode::OK, answer, no_cache_headers()),
        Err(e) => error_response(&e, req_id.as_deref()),
    }
}

/// `CommonAPI.assertTenantScoped`'s refusal of a request that names no project.
pub(super) const PROJECT_ID_REQUIRED_MESSAGE: &str =
    "Project ID is required. Please pass the project ID in the 'tenantid' header.";

/// `RecordOwnershipRoute`'s refusal of a body that names no records in the shape it takes.
pub(super) const RECORD_OWNERSHIP_IDS_MESSAGE: &str =
    "Name the records to ask about by their IDs: { \"ids\": [\"<record ID>\"] }.";

/// The most records one ask names: a list's page is never longer (`RecordOwnership.MAX_RECORDS`).
const RECORD_OWNERSHIP_MAX_RECORDS: usize = 200;

/// The ids a record-ownership request names, as `RecordOwnership.readRequestIds` reads them: each
/// a valid id, once, in lower case, at most [`RECORD_OWNERSHIP_MAX_RECORDS`] of them; text that is
/// no id is left out. `None` when the body names none in the shape it takes - `{ "ids": [...] }`,
/// each of them text.
pub(super) fn record_ownership_ids(body: &Map<String, Value>) -> Option<Vec<Uuid>> {
    let ids = body.get("ids")?.as_array()?.iter();
    let ids: Option<Vec<&str>> = ids.map(Value::as_str).collect();
    let ids = ids?.into_iter();
    let ids = ids.map(|id| id.trim_matches(is_js_whitespace).to_lowercase());
    let mut ids = each_once(ids.filter(|id| crate::session_token::is_uuid_text(id)));
    ids.truncate(RECORD_OWNERSHIP_MAX_RECORDS);
    ids.iter().map(|id| Uuid::parse_str(id).ok()).collect()
}

/// `Response.setNoCacheHeaders`: what is the caller's alone is never kept.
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
pub(super) async fn handle_record_ownership(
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

pub(super) async fn handle_move_item(
    state: &BaseApiState,
    table: &'static PgTableDescriptor,
    id_param: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    raw_body: Bytes,
) -> Response {
    let req_id = extract_request_id(&headers);
    if let Err(e) = check_cookie_write_csrf(&headers, &raw_body) {
        return error_response(&e, req_id.as_deref());
    }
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
    if let Err(e) = assert_product_is_on(state, table, &props).await {
        return error_response(&e, req_id.as_deref());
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

pub(super) fn check_may_manage_archivable(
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

pub(super) async fn handle_archivable_usage_single(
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

pub(super) async fn handle_archivable_usage_bulk(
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
/// is nothing to export, not a failure. For model lists, [`render_rows_as_csv_for_table`] orders
/// the columns by the model's own field order (`_id` first), matching Node's `Response.ts`.
pub fn render_rows_as_csv(rows: &[Map<String, Value>]) -> String {
    let Some(first) = rows.first() else {
        return String::new();
    };
    let columns: Vec<&str> = first.keys().map(String::as_str).collect();
    render_rows_as_csv_with_columns(None, &columns, rows)
}

/// Like [`render_rows_as_csv`], ordering columns by `table.field_order()` with `_id` first
/// (followed by any extra keys not named in the descriptor), matching Node's model field order
/// (`#21701`).
pub fn render_rows_as_csv_for_table(
    table: &PgTableDescriptor,
    rows: &[Map<String, Value>],
) -> String {
    let Some(first) = rows.first() else {
        return String::new();
    };
    let mut columns: Vec<&str> = Vec::with_capacity(first.len());
    if first.contains_key("_id") {
        columns.push("_id");
    }
    for &field in table.field_order() {
        if field != "_id" && first.contains_key(field) && !columns.contains(&field) {
            columns.push(field);
        }
    }
    for key in first.keys() {
        let key_str = key.as_str();
        if !columns.contains(&key_str) {
            columns.push(key_str);
        }
    }
    render_rows_as_csv_with_columns(Some(table), &columns, rows)
}

fn render_rows_as_csv_with_columns(
    table: Option<&PgTableDescriptor>,
    columns: &[&str],
    rows: &[Map<String, Value>],
) -> String {
    if columns.is_empty() {
        return String::new();
    }
    let names: Vec<String> = columns.iter().map(|column| csv_quoted(column)).collect();
    let mut csv = names.join(",");
    for row in rows {
        let cells = columns.iter().map(|column| {
            let value = row.get(*column);
            if let (Some(t), Some(val)) = (table, value) {
                let redacted = crate::wire_response::redact_hashed_value_for_column(t, column, val);
                return csv_cell(Some(&redacted));
            }
            csv_cell(value)
        });
        let cells: Vec<Option<String>> = cells.collect();
        if cells.iter().all(Option::is_none) {
            continue;
        }
        let mut before = "\n";
        for cell in cells {
            csv.push_str(before);
            csv.push_str(&cell.unwrap_or_default());
            before = ",";
        }
    }
    csv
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
        other => Some(csv_quoted(&AsSent(other).to_json())),
    }
}

fn csv_quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}
