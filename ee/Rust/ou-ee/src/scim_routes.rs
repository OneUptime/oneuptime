//! The SCIM routes for users, groups and Bulk requests, and the row each request leaves in its
//! connection's log (`ProjectSCIMLog`, `StatusPageSCIMLog`): what an admin reads to see whom their
//! identity provider added, changed or took out, and which of its requests failed.

use crate::pg_scim::{
    pg_gate_and_auth, scim_base_url, PgScimApiState, PgScimConnection, PgScimStore,
};
use crate::scim::{
    is_bulk_of_deletes_only, parse_scim_filter, parse_scim_json_body, read_bulk_request,
    scim_error_response, scim_json_response, unanswered_group_filter, unanswered_user_filter,
    BulkAction, BulkDone, BulkOperation, ScimFailure, ScimFilterTerm, ScimPage,
    SCIM_BULK_RESPONSE_SCHEMA, SCIM_MAX_BODY_BYTES,
};
use crate::scim_log::ScimLogEntry;
use crate::scim_people::{ScimPerson, ScimTeam};
use axum::body::Body;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use ou_config::js;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::convert::Infallible;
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
#[derive(Default, Serialize)]
struct ListQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<String>,
    #[serde(rename = "startIndex", skip_serializing_if = "Option::is_none")]
    start_index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attributes: Option<String>,
    #[serde(rename = "excludedAttributes", skip_serializing_if = "Option::is_none")]
    excluded_attributes: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for ListQuery {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Infallible> {
        Ok(Self::of(parts.uri.query().unwrap_or_default()))
    }
}

impl ListQuery {
    /// Reads what follows the question mark of an address. A number that cannot be read is one
    /// that was not sent (`parseSCIMQueryParams`).
    fn of(query: &str) -> Self {
        let mut asked = Self::default();
        for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match &*name {
                "filter" => asked.filter = Some(value.into_owned()),
                "startIndex" => asked.start_index = js::parse_int_i64(&value),
                "count" => asked.count = js::parse_int_i64(&value),
                "attributes" => asked.attributes = Some(value.into_owned()),
                "excludedAttributes" => asked.excluded_attributes = Some(value.into_owned()),
                _ => {}
            }
        }
        asked
    }

    /// The equalities the filter asks for, each one `unanswered` says this list answers: any
    /// other filter is refused with the reason, never taken as none.
    fn terms(
        &self,
        unanswered: impl Fn(&[ScimFilterTerm]) -> Option<&'static str>,
    ) -> Result<Vec<ScimFilterTerm>, ScimFailure> {
        let Some(filter) = self.filter.as_deref().filter(|filter| !filter.is_empty()) else {
            return Ok(Vec::new());
        };
        let refused = |why: &str| ScimFailure {
            scim_type: Some("invalidFilter"),
            ..ScimFailure::bad_request(why)
        };
        let terms = parse_scim_filter(filter).map_err(|why| refused(&why.to_string()))?;
        match unanswered(&terms) {
            Some(why) => Err(refused(why)),
            None => Ok(terms),
        }
    }

    /// The page of `all` it asks for.
    fn page<T>(&self, all: Vec<T>) -> ScimPage<T> {
        ScimPage::of(all, self.start_index, self.count)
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
    /// The user or the group it names.
    id: Option<String>,
    /// The filter and the page of a list.
    query: Option<Value>,
    /// What it sent: nothing for a read or a delete.
    body: Value,
    /// Where the connection's resources are.
    base: String,
}

/// What a request did: its answer, and what the log says of it.
#[derive(Default)]
struct Done {
    status: StatusCode,
    said: String,
    body: Option<Value>,
    user: Option<String>,
    group: Option<String>,
    /// Whether part of it failed.
    is_partial: bool,
    counts: Option<Value>,
}

impl Done {
    fn ok(said: &str, body: Value) -> Self {
        Self {
            said: said.to_string(),
            body: Some(body),
            ..Self::default()
        }
    }
}

/// Those of `details` that are known.
fn known<const N: usize>(details: [(&str, Value); N]) -> Option<Value> {
    let known = details.into_iter().filter(|(_, value)| !value.is_null());
    let known = known.map(|(key, value)| (key.to_string(), value));
    let known: Map<String, Value> = known.collect();
    (!known.is_empty()).then_some(Value::Object(known))
}

/// Where a request goes: the connection, and the resource of it, if one.
struct Target<'a> {
    scim_id: &'a str,
    is_status_page: bool,
    /// `Users`, `Groups` or `Bulk`.
    resource: &'static str,
    id: Option<&'a str>,
}

/// Reads a SCIM request body up to `max_bytes` ONLY after authentication succeeds, returning
/// `413 Payload Too Large` when the body exceeds the limit.
pub(crate) async fn read_scim_body(body: Body, max_bytes: usize) -> Result<Value, Response> {
    let bytes = axum::body::to_bytes(body, max_bytes).await.map_err(|_| {
        scim_error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            None,
            "SCIM request body exceeds the maximum allowed size.",
        )
    })?;
    parse_scim_json_body(&bytes)
}

impl<'a> Call<'a> {
    /// Lets the request in, or answers why it does not go on. Authenticates the caller before
    /// reading the request body so unauthenticated requests never buffer up to 50 MiB.
    async fn begin(
        state: &'a PgScimApiState,
        target: Target<'_>,
        (operation, method): (&'static str, &'static str),
        headers: &HeaderMap,
        body: Option<Body>,
    ) -> Result<Self, Response> {
        let Target {
            scim_id,
            is_status_page,
            resource,
            id,
        } = target;
        let conn = pg_gate_and_auth(state, scim_id, headers, is_status_page).await?;
        let body = match body {
            Some(body) => read_scim_body(body, SCIM_MAX_BODY_BYTES).await?,
            None => Value::Null,
        };
        let scope = if is_status_page {
            "status-page-scim"
        } else {
            "scim"
        };
        let of_id = id.map(|id| format!("/{id}")).unwrap_or_default();
        Ok(Self {
            state,
            conn,
            is_status_page,
            operation,
            method,
            path: format!("/{scope}/v2/{scim_id}/{resource}{of_id}"),
            id: id.map(str::to_string),
            query: None,
            body,
            base: scim_base_url(state, scim_id, is_status_page),
        })
    }

    /// The request, with what its list was asked with for the log.
    fn asked(mut self, query: &ListQuery) -> Self {
        let sent = serde_json::to_value(query).ok();
        self.query = sent.filter(|sent| *sent != json!({}));
        self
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

    /// The user, or the group, the request was about, as far as it and its answer say.
    fn concerned(&self, entry: &ScimLogEntry<'_>) -> (Option<Value>, Option<Value>) {
        let answered = entry.response_body.unwrap_or(&Value::Null);
        let id = json!(answered["id"].as_str().or(self.id.as_deref()));
        if self.operation.ends_with("User") {
            let user = known([
                ("userId", id),
                ("email", json!(entry.affected_user_email)),
                ("name", answered["displayName"].clone()),
                ("active", answered["active"].clone()),
            ]);
            return (user, None);
        }
        if self.operation.ends_with("Group") {
            let members = answered["members"].as_array().map(Vec::len);
            let group = known([
                ("groupId", id),
                ("displayName", json!(entry.affected_group_name)),
                ("memberCount", json!(members)),
            ]);
            return (None, group);
        }
        (None, None)
    }

    /// Writes what came of the request to the connection's log, and answers it.
    async fn answer(self, outcome: Result<Done, ScimFailure>) -> Response {
        let failure = outcome.as_ref().err().map(ScimFailure::body);
        let entry = match &outcome {
            Ok(done) => ScimLogEntry {
                status: if done.is_partial {
                    "Warning"
                } else {
                    "Success"
                },
                status_message: &done.said,
                http_status_code: done.status,
                affected_user_email: done.user.as_deref(),
                affected_group_name: done.group.as_deref(),
                response_body: done.body.as_ref(),
                additional_context: done.counts.as_ref(),
                ..ScimLogEntry::default()
            },
            Err(refused) => {
                // An identity provider asks for somebody to find out whether to add them: that
                // they are not there is its answer, and no error.
                let is_answer = refused.status == StatusCode::NOT_FOUND && self.body.is_null();
                if !is_answer {
                    self.conn.note(format!("Stopped: {}", refused.detail));
                }
                let named = |key: &str| self.body[key].as_str().map(str::trim);
                ScimLogEntry {
                    status: if is_answer { "Success" } else { "Error" },
                    status_message: &refused.detail,
                    http_status_code: refused.status,
                    affected_user_email: named("userName"),
                    affected_group_name: named("displayName")
                        .filter(|_| self.operation.ends_with("Group")),
                    response_body: failure.as_ref(),
                    ..ScimLogEntry::default()
                }
            }
        };
        let (user_details, group_details) = self.concerned(&entry);
        let entry = ScimLogEntry {
            operation_type: self.operation,
            http_method: self.method,
            request_path: &self.path,
            query: self.query.as_ref(),
            request_body: Some(&self.body).filter(|body| !body.is_null()),
            user_details,
            group_details,
            ..entry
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
    query: ListQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, None, false);
    let call = Call::begin(&state, target, ("ListUsers", "GET"), &headers, None).await?;
    let call = call.asked(&query);
    let outcome = async {
        let terms = query.terms(|terms| unanswered_user_filter(terms, false))?;
        let page = query.page(call.store().list_project_users(&call.conn, &terms).await?);
        let people = page.items.iter().map(|person| person.render(&call.base));
        Ok(Done::ok("Users listed", page.answer(people.collect())))
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn create_project_user(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    let target = users(&scim_id, None, false);
    let what = ("CreateUser", "POST");
    let call = Call::begin(&state, target, what, &headers, Some(body)).await?;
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
    body: Body,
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
    body: Body,
) -> Result<Response, Response> {
    change_project_user(&state, ids.0, &headers, body, true).await
}

async fn patch_project_user(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    change_project_user(&state, ids.0, &headers, body, false).await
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
    query: ListQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = groups(&scim_id, None);
    let call = Call::begin(&state, target, ("ListGroups", "GET"), &headers, None).await?;
    let call = call.asked(&query);
    let outcome = async {
        let terms = query.terms(unanswered_group_filter)?;
        let page = query.page(call.store().list_project_groups(&call.conn, &terms).await?);
        let groups = call
            .store()
            .render_groups(&call.conn, &call.base, &page.items, query.shows_members())
            .await?;
        Ok(Done::ok("Groups listed", page.answer(groups)))
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn create_group(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    let target = groups(&scim_id, None);
    let what = ("CreateGroup", "POST");
    let call = Call::begin(&state, target, what, &headers, Some(body)).await?;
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
    query: ListQuery,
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
    body: Body,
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
    body: Body,
) -> Result<Response, Response> {
    change_group(&state, ids.0, &headers, body, true).await
}

async fn patch_group(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    change_group(&state, ids.0, &headers, body, false).await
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
        said: "Group deleted".to_string(),
        group: Some(team.name),
        ..Done::default()
    });
    Ok(call.answer(outcome).await)
}

// ================================================================================================
// A status page's users
// ================================================================================================

async fn list_page_users(
    State(state): Scim,
    Path(scim_id): Path<String>,
    query: ListQuery,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, None, true);
    let call = Call::begin(&state, target, ("ListUsers", "GET"), &headers, None).await?;
    let call = call.asked(&query);
    let outcome = async {
        let terms = query.terms(|terms| unanswered_user_filter(terms, true))?;
        let store = call.store();
        let page = query.page(store.list_status_page_users(&call.conn, &terms).await?);
        let readers = page.items.iter();
        let readers = readers.map(|reader| PgScimStore::render_user_view(&call.base, reader));
        Ok(Done::ok("Users listed", page.answer(readers.collect())))
    }
    .await;
    Ok(call.answer(outcome).await)
}

async fn create_page_user(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    let target = users(&scim_id, None, true);
    let what = ("CreateUser", "POST");
    let call = Call::begin(&state, target, what, &headers, Some(body)).await?;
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

async fn change_page_user(
    state: &PgScimApiState,
    (scim_id, id): (String, String),
    headers: &HeaderMap,
    body: Body,
    is_put: bool,
) -> Result<Response, Response> {
    let target = users(&scim_id, Some(&id), true);
    let what = ("UpdateUser", if is_put { "PUT" } else { "PATCH" });
    let call = Call::begin(state, target, what, headers, Some(body)).await?;
    let changed = call
        .store()
        .update_status_page_user(&call.conn, &id, &call.body, is_put, &call.base)
        .await;
    let outcome = changed.map(|changed| Done {
        user: changed["userName"].as_str().map(str::to_string),
        ..Done::ok("User updated", changed)
    });
    Ok(call.answer(outcome).await)
}

async fn put_page_user(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    change_page_user(&state, ids.0, &headers, body, true).await
}

async fn patch_page_user(
    State(state): Scim,
    ids: Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    change_page_user(&state, ids.0, &headers, body, false).await
}

async fn delete_page_user(
    State(state): Scim,
    Path((scim_id, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let target = users(&scim_id, Some(&id), true);
    let call = Call::begin(&state, target, ("DeleteUser", "DELETE"), &headers, None).await?;
    let deleted = call.store().delete_status_page_user(&call.conn, &id).await;
    let outcome = deleted.map(|email| Done {
        status: StatusCode::NO_CONTENT,
        said: "User deprovisioned".to_string(),
        user: Some(email),
        ..Done::default()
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
    body: Body,
) -> Result<Response, Response> {
    bulk(&state, &scim_id, &headers, body, false).await
}

async fn page_bulk(
    State(state): Scim,
    Path(scim_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Response> {
    bulk(&state, &scim_id, &headers, body, true).await
}

async fn bulk(
    state: &PgScimApiState,
    scim_id: &str,
    headers: &HeaderMap,
    body: Body,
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
    if !is_bulk_of_deletes_only(body) {
        call.on_the_plan()?;
    }
    let operations = read_bulk_request(body).map_err(|why| ScimFailure::bad_request(&why))?;
    let fail_on_errors = body["failOnErrors"].as_f64().unwrap_or(0.0);
    let mut results = Vec::with_capacity(operations.len());
    let (mut successes, mut errors) = (0_u32, 0_u32);
    for (operation, number) in operations.iter().zip(1..) {
        let (method, path) = (operation.method, operation.path);
        call.conn
            .note(format!("Operation {number}: {method} {path}"));
        let mut result = Map::from_iter([("method".to_string(), json!(operation.method))]);
        if let Some(bulk_id) = operation.bulk_id {
            result.insert("bulkId".to_string(), bulk_id.clone());
        }
        match run_bulk_operation(call, operation).await {
            Ok(done) => {
                successes += 1;
                result.insert("status".to_string(), json!(done.status));
                result.insert("location".to_string(), json!(done.location));
                if let Some(response) = done.response {
                    result.insert("response".to_string(), response);
                }
            }
            Err(failure) => {
                errors += 1;
                call.conn
                    .note(format!("Operation {number} failed: {}", failure.detail));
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
    let left = operations.len() - results.len();
    if left > 0 {
        call.conn.note(format!(
            "Stopped here, as failOnErrors asks. Operations not run: {left}."
        ));
    }
    let said = format!(
        "Processed {} operations with {errors} errors",
        results.len()
    );
    let answer = json!({ "schemas": [SCIM_BULK_RESPONSE_SCHEMA], "Operations": results });
    Ok(Done {
        is_partial: errors > 0,
        counts: known([
            ("totalOperations", json!(operations.len())),
            ("successfulOperations", json!(successes)),
            ("failedOperations", json!(errors)),
            ("failOnErrors", body["failOnErrors"].clone()),
        ]),
        ..Done::ok(&said, answer)
    })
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
        ("Groups", _, true) => Err(ScimFailure::bad_request(
            "Groups are not supported for Status Page SCIM. Only Users are available.",
        )),
        (resource_type, _, _) => Err(ScimFailure::bad_request(&format!(
            "Unknown resource type: {resource_type}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_scim_body_returns_payload_too_large_above_limit() {
        let valid = read_scim_body(Body::from(r#"{"active":true}"#), 32).await;
        assert_eq!(valid.ok(), Some(json!({ "active": true })));
        let oversized = Body::from(vec![b'a'; 32]);
        let err = read_scim_body(oversized, 16).await;
        assert_eq!(
            err.err().map(|resp| resp.status()),
            Some(StatusCode::PAYLOAD_TOO_LARGE)
        );
    }
}
