//! The SCIM routes for users, groups and Bulk requests, and the row each request leaves in its
//! connection's log (`ProjectSCIMLog`, `StatusPageSCIMLog`): what an admin reads to see whom their
//! identity provider added, changed or took out, and which of its requests failed.

use crate::pg_scim::{
    pg_gate_and_auth, scim_base_url, PgScimApiState, PgScimConnection, PgScimStore, ScimLogEntry,
};
use crate::scim::{
    evaluate_below_plan_scim, paginate_scim_list, parse_scim_filter, parse_scim_json_body,
    read_bulk_request, scim_json_response, unanswered_group_filter, unanswered_user_filter,
    BelowPlanDecision, BulkAction, BulkDone, BulkOperation, ScimFailure, ScimFilterTerm,
    SCIM_BULK_RESPONSE_SCHEMA,
};
use crate::scim_people::{ScimPerson, ScimTeam};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;

type Scim = State<Arc<PgScimApiState>>;

/// The routes of a project's connections (`/scim/v2/:projectScimId`) and of status pages'
/// (`/status-page-scim/v2/:statusPageScimId`).
pub(crate) fn routes() -> Router<Arc<PgScimApiState>> {
    Router::new()
        .route(
            "/scim/v2/{scim_id}/Users",
            get(list_project_users).post(create_project_user),
        )
        .route(
            "/scim/v2/{scim_id}/Users/{id}",
            get(get_project_user)
                .put(put_project_user)
                .patch(patch_project_user)
                .delete(delete_project_user),
        )
        .route(
            "/scim/v2/{scim_id}/Groups",
            get(list_groups).post(create_group),
        )
        .route(
            "/scim/v2/{scim_id}/Groups/{id}",
            get(get_group)
                .put(put_group)
                .patch(patch_group)
                .delete(delete_group),
        )
        .route("/scim/v2/{scim_id}/Bulk", post(project_bulk))
        .route(
            "/status-page-scim/v2/{scim_id}/Users",
            get(list_page_users).post(create_page_user),
        )
        .route(
            "/status-page-scim/v2/{scim_id}/Users/{id}",
            get(get_page_user)
                .put(put_page_user)
                .patch(patch_page_user)
                .delete(delete_page_user),
        )
        .route("/status-page-scim/v2/{scim_id}/Bulk", post(page_bulk))
}

/// What a list is asked with.
#[derive(Deserialize)]
struct ListQuery {
    filter: Option<String>,
    #[serde(rename = "startIndex")]
    start_index: Option<i64>,
    count: Option<i64>,
    attributes: Option<String>,
    #[serde(rename = "excludedAttributes")]
    excluded_attributes: Option<String>,
}

impl ListQuery {
    /// The equalities the filter asks for, each one `unanswered` says this list answers: any
    /// other filter is refused, never taken as none.
    fn terms(
        &self,
        unanswered: impl Fn(&[ScimFilterTerm]) -> Option<&'static str>,
    ) -> Result<Vec<ScimFilterTerm>, ScimFailure> {
        let Some(filter) = self.filter.as_deref().filter(|filter| !filter.is_empty()) else {
            return Ok(Vec::new());
        };
        let terms = parse_scim_filter(filter).unwrap_or_default();
        let refusal = match terms.as_slice() {
            [] => Some("Invalid SCIM filter expression"),
            terms => unanswered(terms),
        };
        match refusal {
            Some(detail) => Err(ScimFailure {
                scim_type: Some("invalidFilter"),
                ..ScimFailure::bad_request(detail)
            }),
            None => Ok(terms),
        }
    }

    /// Whether the request leaves a group's members out: `excludedAttributes` names them, or
    /// `attributes` names others and not them (RFC 7644, section 3.4.2.5). Microsoft Entra ID
    /// looks groups up with `excludedAttributes=members`.
    fn shows_members(&self) -> bool {
        let names_members = |names: &Option<String>| {
            let mut names = names.as_deref()?.split(',');
            Some(names.any(|name| name.trim().eq_ignore_ascii_case("members")))
        };
        names_members(&self.excluded_attributes) != Some(true)
            && names_members(&self.attributes) != Some(false)
    }
}

/// A request its connection's token let through.
struct Call<'a> {
    state: &'a PgScimApiState,
    conn: PgScimConnection,
    is_status_page: bool,
    /// What the log calls the request: `CreateUser`, `UpdateGroup`.
    operation: &'static str,
    method: &'static str,
    path: String,
    /// What it sent: nothing for a read or a delete.
    body: Value,
    /// Where the connection's resources are.
    base: String,
}

/// What a request did: its answer, and what the log says of it.
struct Done {
    status: StatusCode,
    said: &'static str,
    body: Option<Value>,
    user: Option<String>,
    group: Option<String>,
}

impl Done {
    fn ok(said: &'static str, body: Value) -> Self {
        Self {
            status: StatusCode::OK,
            said,
            body: Some(body),
            user: None,
            group: None,
        }
    }
}

/// Where a request goes: the connection, and the resource of it, if one.
struct Target<'a> {
    scim_id: &'a str,
    is_status_page: bool,
    /// `Users`, `Groups` or `Bulk`.
    resource: &'static str,
    id: Option<&'a str>,
}

impl<'a> Call<'a> {
    /// Lets the request in, or answers why it does not go on.
    async fn begin(
        state: &'a PgScimApiState,
        target: Target<'_>,
        (operation, method): (&'static str, &'static str),
        headers: &HeaderMap,
        body: Option<&[u8]>,
    ) -> Result<Self, Response> {
        let Target {
            scim_id,
            is_status_page,
            resource,
            id,
        } = target;
        let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
        let body = match body {
            Some(body) => parse_scim_json_body(body)?,
            None => Value::Null,
        };
        let scope = if is_status_page {
            "status-page-scim"
        } else {
            "scim"
        };
        let id = id.map(|id| format!("/{id}")).unwrap_or_default();
        Ok(Self {
            state,
            conn,
            is_status_page,
            operation,
            method,
            path: format!("/{scope}/v2/{scim_id}/{resource}{id}"),
            body,
            base: scim_base_url(state, scim_id, is_status_page),
        })
    }

    fn store(&self) -> &PgScimStore {
        &self.state.store
    }

    /// The refusal of a request that gives access, below the plan SCIM needs.
    fn on_the_plan(&self) -> Result<(), ScimFailure> {
        if self.conn.config.below_plan {
            return Err(ScimFailure::below_plan(&self.conn.config.stopped_message()));
        }
        Ok(())
    }

    /// Writes what came of the request to the connection's log, and answers it.
    async fn answer(self, outcome: Result<Done, ScimFailure>) -> Response {
        let failure = outcome.as_ref().err().map(ScimFailure::body);
        let (status, said, user, group, answered) = match &outcome {
            Ok(done) => (
                done.status,
                done.said,
                done.user.clone(),
                done.group.clone(),
                done.body.as_ref(),
            ),
            Err(refused) => {
                let named = |key: &str| self.body[key].as_str().map(|name| name.trim().to_string());
                (
                    refused.status,
                    refused.detail.as_str(),
                    named("userName"),
                    named("displayName").filter(|_| self.operation.ends_with("Group")),
                    failure.as_ref(),
                )
            }
        };
        let entry = ScimLogEntry {
            operation_type: self.operation,
            status: if outcome.is_ok() { "Success" } else { "Error" },
            status_message: said,
            http_method: self.method,
            request_path: self.path.clone(),
            http_status_code: i32::from(status.as_u16()),
            affected_user_email: user,
            affected_group_name: group,
            request_body: Some(&self.body).filter(|body| !body.is_null()),
            response_body: answered,
        };
        self.store().record_scim_log(&self.conn, entry).await;
        match outcome {
            Ok(Done {
                status,
                body: Some(body),
                ..
            }) => {
                let location = body["meta"]["location"].as_str().map(str::to_string);
                let mut answer = scim_json_response(status, body);
                let location = location.filter(|_| self.method == "POST");
                if let Some(Ok(location)) = location.map(|url| HeaderValue::from_str(&url)) {
                    answer.headers_mut().insert(header::LOCATION, location);
                }
                answer
            }
            Ok(done) => done.status.into_response(),
            Err(failure) => failure.into_response(),
        }
    }

    fn person(&self, status: StatusCode, said: &'static str, person: &ScimPerson) -> Done {
        Done {
            status,
            user: Some(person.address()),
            ..Done::ok(said, person.render(&self.base))
        }
    }

    async fn group(
        &self,
        status: StatusCode,
        said: &'static str,
        team: &ScimTeam,
        shows_members: bool,
    ) -> Result<Done, ScimFailure> {
        let teams = std::slice::from_ref(team);
        let groups = self
            .store()
            .render_groups(&self.conn, &self.base, teams, shows_members)
            .await?;
        Ok(Done {
            status,
            group: Some(team.name.clone()),
            ..Done::ok(said, groups.into_iter().next().unwrap_or_default())
        })
    }
}

// ================================================================================================
// A project's users
// ================================================================================================

fn users<'a>(scim_id: &'a str, id: Option<&'a str>, is_status_page: bool) -> Target<'a> {
    Target {
        scim_id,
        is_status_page,
        resource: "Users",
        id,
    }
}

async fn list_project_users(
    State(state): Scim,
    Path(scim_id): Path<String>,
    Query(query): Query<ListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, None, false);
    let call = Call::begin(&state, target, ("ListUsers", "GET"), &headers, None).await?;
    let outcome = async {
        let terms = query.terms(|terms| unanswered_user_filter(terms, false))?;
        let people = call.store().list_project_users(&call.conn, &terms).await?;
        let people = people.iter().map(|person| person.render(&call.base));
        let page = paginate_scim_list(people.collect(), query.start_index, query.count);
        Ok(Done::ok("Users listed", page))
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn create_project_user(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let target = users(&scim_id, None, false);
    let what = ("CreateUser", "POST");
    let call = Call::begin(&state, target, what, &headers, Some(&body)).await?;
    let outcome = async {
        call.on_the_plan()?;
        let created = call
            .store()
            .create_project_user(&call.conn, &call.body, &state.license)
            .await?;
        Ok(call.person(StatusCode::CREATED, "User provisioned", &created))
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn get_project_user(
    State(state): Scim,
    Path((scim_id, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, Some(&id), false);
    let call = Call::begin(&state, target, ("GetUser", "GET"), &headers, None).await?;
    let found = call.store().get_project_user(&call.conn, &id).await;
    let outcome = found.map(|person| call.person(StatusCode::OK, "User read", &person));
    Ok(call.answer(outcome).await)
}

async fn change_project_user(
    state: &PgScimApiState,
    (scim_id, id): (String, String),
    headers: &HeaderMap,
    body: &[u8],
    is_put: bool,
) -> Result<Response, Response> {
    let target = users(&scim_id, Some(&id), false);
    let method = if is_put { "PUT" } else { "PATCH" };
    let what = ("UpdateUser", method);
    let call = Call::begin(state, target, what, headers, Some(body)).await?;
    let changed = call
        .store()
        .update_project_user(&call.conn, &id, &call.body, is_put)
        .await;
    let outcome = changed.map(|person| call.person(StatusCode::OK, "User updated", &person));
    Ok(call.answer(outcome).await)
}

async fn put_project_user(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    change_project_user(&state, ids.0, &headers, &body, true).await
}

async fn patch_project_user(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    change_project_user(&state, ids.0, &headers, &body, false).await
}

async fn delete_project_user(
    State(state): Scim,
    Path((scim_id, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, Some(&id), false);
    let call = Call::begin(&state, target, ("DeleteUser", "DELETE"), &headers, None).await?;
    let deleted = call.store().delete_project_user(&call.conn, &id).await;
    let outcome = deleted.map(|person| Done {
        body: None,
        ..call.person(StatusCode::NO_CONTENT, "User deprovisioned", &person)
    });
    Ok(call.answer(outcome).await)
}

// ================================================================================================
// A project's groups
// ================================================================================================

fn groups<'a>(scim_id: &'a str, id: Option<&'a str>) -> Target<'a> {
    Target {
        resource: "Groups",
        ..users(scim_id, id, false)
    }
}

async fn list_groups(
    State(state): Scim,
    Path(scim_id): Path<String>,
    Query(query): Query<ListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = groups(&scim_id, None);
    let call = Call::begin(&state, target, ("ListGroups", "GET"), &headers, None).await?;
    let outcome = async {
        let terms = query.terms(unanswered_group_filter)?;
        let teams = call.store().list_project_groups(&call.conn, &terms).await?;
        let listed = call
            .store()
            .render_groups(&call.conn, &call.base, &teams, query.shows_members())
            .await?;
        let page = paginate_scim_list(listed, query.start_index, query.count);
        Ok(Done::ok("Groups listed", page))
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn create_group(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let target = groups(&scim_id, None);
    let what = ("CreateGroup", "POST");
    let call = Call::begin(&state, target, what, &headers, Some(&body)).await?;
    let outcome = async {
        call.on_the_plan()?;
        let made = call.store().create_project_group(&call.conn, &call.body);
        let (team, is_made) = made.await?;
        let (status, said) = if is_made {
            (StatusCode::CREATED, "Group created")
        } else {
            (StatusCode::OK, "Existing team adopted as SCIM group")
        };
        call.group(status, said, &team, true).await
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn get_group(
    State(state): Scim,
    Path((scim_id, id)): Path<(String, String)>,
    Query(query): Query<ListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = groups(&scim_id, Some(&id));
    let call = Call::begin(&state, target, ("GetGroup", "GET"), &headers, None).await?;
    let outcome = async {
        let team = call.store().get_project_group(&call.conn, &id).await?;
        call.group(StatusCode::OK, "Group read", &team, query.shows_members())
            .await
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn change_group(
    state: &PgScimApiState,
    (scim_id, id): (String, String),
    headers: &HeaderMap,
    body: &[u8],
    is_put: bool,
) -> Result<Response, Response> {
    let target = groups(&scim_id, Some(&id));
    let method = if is_put { "PUT" } else { "PATCH" };
    let what = ("UpdateGroup", method);
    let call = Call::begin(state, target, what, headers, Some(body)).await?;
    let outcome = async {
        let team = if is_put {
            let store = call.store();
            store
                .replace_project_group(&call.conn, &id, &call.body)
                .await?
        } else {
            let operations = call.body.get("Operations");
            let store = call.store();
            store
                .patch_project_group(&call.conn, &id, operations)
                .await?
        };
        call.group(StatusCode::OK, "Group updated", &team, true)
            .await
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn put_group(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    change_group(&state, ids.0, &headers, &body, true).await
}

async fn patch_group(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    change_group(&state, ids.0, &headers, &body, false).await
}

async fn delete_group(
    State(state): Scim,
    Path((scim_id, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = groups(&scim_id, Some(&id));
    let what = ("DeleteGroup", "DELETE");
    let call = Call::begin(&state, target, what, &headers, None).await?;
    let deleted = call.store().delete_project_group(&call.conn, &id).await;
    let outcome = deleted.map(|team| Done {
        status: StatusCode::NO_CONTENT,
        said: "Group deleted",
        body: None,
        user: None,
        group: Some(team.name),
    });
    Ok(call.answer(outcome).await)
}

// ================================================================================================
// A status page's users
// ================================================================================================

async fn list_page_users(
    State(state): Scim,
    Path(scim_id): Path<String>,
    Query(query): Query<ListQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, None, true);
    let call = Call::begin(&state, target, ("ListUsers", "GET"), &headers, None).await?;
    let outcome = async {
        let terms = query.terms(|terms| unanswered_user_filter(terms, true))?;
        let readers = call
            .store()
            .list_status_page_users(&call.conn, &terms)
            .await?;
        let readers = readers
            .iter()
            .map(|reader| PgScimStore::render_user_view(&call.base, reader));
        let page = paginate_scim_list(readers.collect(), query.start_index, query.count);
        Ok(Done::ok("Users listed", page))
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn create_page_user(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let target = users(&scim_id, None, true);
    let what = ("CreateUser", "POST");
    let call = Call::begin(&state, target, what, &headers, Some(&body)).await?;
    let outcome = async {
        call.on_the_plan()?;
        let created = call
            .store()
            .create_status_page_user(&call.conn, &call.body)
            .await?;
        Ok(Done {
            status: StatusCode::CREATED,
            user: Some(created.email.clone()),
            ..Done::ok(
                "User provisioned",
                PgScimStore::render_user_view(&call.base, &created),
            )
        })
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn get_page_user(
    State(state): Scim,
    Path((scim_id, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, Some(&id), true);
    let call = Call::begin(&state, target, ("GetUser", "GET"), &headers, None).await?;
    let found = call.store().get_status_page_user(&call.conn, &id).await;
    let outcome = found.map(|reader| Done {
        user: Some(reader.email.clone()),
        ..Done::ok(
            "User read",
            PgScimStore::render_user_view(&call.base, &reader),
        )
    });
    Ok(call.answer(outcome).await)
}

/// What a change of a status page's user may still do: below the plan SCIM needs, a
/// deactivation only.
fn page_user_change(call: &Call<'_>, method: &Method, body: &Value) -> Result<Value, ScimFailure> {
    let below_plan = call.conn.config.below_plan;
    match evaluate_below_plan_scim(below_plan, method, "Users", Some(body)) {
        BelowPlanDecision::Allow => Ok(body.clone()),
        BelowPlanDecision::AllowDeprovisionOnly(allowed) => Ok(allowed),
        BelowPlanDecision::Reject402 => Err(ScimFailure::below_plan(
            &call.conn.config.stopped_message(),
        )),
    }
}

async fn change_page_user(
    state: &PgScimApiState,
    (scim_id, id): (String, String),
    headers: &HeaderMap,
    body: &[u8],
    method: Method,
) -> Result<Response, Response> {
    let target = users(&scim_id, Some(&id), true);
    let is_put = method == Method::PUT;
    let what = ("UpdateUser", if is_put { "PUT" } else { "PATCH" });
    let call = Call::begin(state, target, what, headers, Some(body)).await?;
    let outcome = async {
        let change = page_user_change(&call, &method, &call.body)?;
        let changed = call
            .store()
            .update_status_page_user(&call.conn, &id, &change, is_put, &call.base)
            .await?;
        Ok(Done {
            user: changed["userName"].as_str().map(str::to_string),
            ..Done::ok("User updated", changed)
        })
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn put_page_user(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    change_page_user(&state, ids.0, &headers, &body, Method::PUT).await
}

async fn patch_page_user(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    change_page_user(&state, ids.0, &headers, &body, Method::PATCH).await
}

async fn delete_page_user(
    State(state): Scim,
    Path((scim_id, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, Some(&id), true);
    let call = Call::begin(&state, target, ("DeleteUser", "DELETE"), &headers, None).await?;
    let deleted = call.store().delete_status_page_user(&call.conn, &id).await;
    let outcome = deleted.map(|()| Done {
        status: StatusCode::NO_CONTENT,
        said: "User deprovisioned",
        body: None,
        user: None,
        group: None,
    });
    Ok(call.answer(outcome).await)
}

// ================================================================================================
// Bulk (RFC 7644, section 3.7)
// ================================================================================================

async fn project_bulk(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    bulk(&state, &scim_id, &headers, &body, false).await
}

async fn page_bulk(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    bulk(&state, &scim_id, &headers, &body, true).await
}

async fn bulk(
    state: &PgScimApiState,
    scim_id: &str,
    headers: &HeaderMap,
    body: &[u8],
    is_status_page: bool,
) -> Result<Response, Response> {
    let target = Target {
        resource: "Bulk",
        ..users(scim_id, None, is_status_page)
    };
    let what = ("BulkOperation", "POST");
    let call = Call::begin(state, target, what, headers, Some(body)).await?;
    let outcome = run_bulk(&call).await;
    Ok(call.answer(outcome).await)
}

/// Runs a Bulk request's operations in order, each as its own route would, until as many failed
/// as `failOnErrors` allows.
async fn run_bulk(call: &Call<'_>) -> Result<Done, ScimFailure> {
    let body = &call.body;
    let below_plan = call.conn.config.below_plan;
    if evaluate_below_plan_scim(below_plan, &Method::POST, "Bulk", Some(body))
        == BelowPlanDecision::Reject402
    {
        call.on_the_plan()?;
    }
    let operations = read_bulk_request(body).map_err(|why| ScimFailure::bad_request(&why))?;
    let fail_on_errors = body["failOnErrors"].as_f64().unwrap_or(0.0);
    let mut results = Vec::with_capacity(operations.len());
    let mut errors = 0_u32;
    for operation in &operations {
        let mut result = Map::from_iter([("method".to_string(), json!(operation.method))]);
        if let Some(bulk_id) = operation.bulk_id {
            result.insert("bulkId".to_string(), bulk_id.clone());
        }
        match run_bulk_operation(call, operation).await {
            Ok(done) => {
                result.insert("status".to_string(), json!(done.status));
                result.insert("location".to_string(), json!(done.location));
                if let Some(response) = done.response {
                    result.insert("response".to_string(), response);
                }
            }
            Err(failure) => {
                errors += 1;
                let status = failure.status.as_u16().to_string();
                result.insert("status".to_string(), json!(status));
                result.insert("response".to_string(), failure.body());
            }
        }
        results.push(Value::Object(result));
        if fail_on_errors > 0.0 && f64::from(errors) >= fail_on_errors {
            break;
        }
    }
    let answer = json!({ "schemas": [SCIM_BULK_RESPONSE_SCHEMA], "Operations": results });
    Ok(Done::ok("Bulk operations run", answer))
}

async fn run_bulk_operation(
    call: &Call<'_>,
    operation: &BulkOperation<'_>,
) -> Result<BulkDone, ScimFailure> {
    let (store, conn, base) = (call.store(), &call.conn, call.base.as_str());
    let data = operation.data;
    let done = |status, id: &str, response| BulkDone {
        status,
        location: format!("{base}/{}/{id}", operation.resource_type),
        response,
    };
    let group = async |team: ScimTeam| {
        let team = std::slice::from_ref(&team);
        let rendered = store.render_groups(conn, base, team, true).await?;
        Ok::<_, ScimFailure>(rendered.into_iter().next())
    };
    match (
        operation.resource_type,
        operation.action,
        call.is_status_page,
    ) {
        ("Users", BulkAction::Create, false) => {
            let license = &call.state.license;
            let person = store.create_project_user(conn, data, license).await?;
            let id = person.id.to_string();
            Ok(done("201", &id, Some(person.render(base))))
        }
        ("Users", BulkAction::Create, true) => {
            let reader = store.create_status_page_user(conn, data).await?;
            let view = PgScimStore::render_user_view(base, &reader);
            Ok(done("201", &reader.record.id, Some(view)))
        }
        ("Users", BulkAction::Replace(id) | BulkAction::Patch(id), is_status_page) => {
            let is_put = matches!(operation.action, BulkAction::Replace(_));
            let changed = if is_status_page {
                store
                    .update_status_page_user(conn, id, data, is_put, base)
                    .await?
            } else {
                let person = store.update_project_user(conn, id, data, is_put).await?;
                person.render(base)
            };
            Ok(done("200", id, Some(changed)))
        }
        ("Users", BulkAction::Delete(id), false) => {
            store.delete_project_user(conn, id).await?;
            Ok(done("204", id, None))
        }
        ("Users", BulkAction::Delete(id), true) => {
            store.delete_status_page_user(conn, id).await?;
            Ok(done("204", id, None))
        }
        ("Groups", BulkAction::Create, false) => {
            let (team, is_made) = store.create_project_group(conn, data).await?;
            let status = if is_made { "201" } else { "200" };
            let id = team.id.to_string();
            Ok(done(status, &id, group(team).await?))
        }
        ("Groups", BulkAction::Replace(id), false) => {
            let team = store.replace_project_group(conn, id, data).await?;
            Ok(done("200", id, group(team).await?))
        }
        ("Groups", BulkAction::Patch(id), false) => {
            let operations = data.get("Operations");
            let team = store.patch_project_group(conn, id, operations).await?;
            Ok(done("200", id, group(team).await?))
        }
        ("Groups", BulkAction::Delete(id), false) => {
            store.delete_project_group(conn, id).await?;
            Ok(done("204", id, None))
        }
        (resource_type, _, _) => Err(ScimFailure::bad_request(&format!(
            "Unknown resource type: {resource_type}"
        ))),
    }
}
