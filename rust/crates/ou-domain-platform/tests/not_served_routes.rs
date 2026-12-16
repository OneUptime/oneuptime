//! Every route of the platform that this server does not serve yet refuses:
//! first as Node's route refuses a caller it would not let through, in
//! Node's words and in the field Node answers in, then - for a caller Node
//! would let through - saying the server does not serve it, as Node's error
//! handler answers a thrown `BadDataException`. One test per source file:
//! `dashboards_integrations.rs`, `security_data.rs`,
//! `status_pages_forms.rs` and `workspace_routes.rs`.

mod common;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use common::{
    api_key_headers, bearer, labelled_member_headers, member_headers, outsider_headers,
    project_api_key_headers, resolver, send, send_json, user_headers, HttpResponse, TestResult,
};
use ou_base_api::{ProjectAuthState, UserSessionClaims};
use ou_db_pg::{find_table, operational_wildcard_for, DatabaseRequestType, RbacEngine};
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_platform::dashboards_integrations::{
    INVENTORY_ITEM_READ, INVENTORY_ITEM_RELATIONSHIP_READ, MATTERMOST_NOT_SERVED,
    SERVICE_NAMES_READ,
};
use ou_domain_platform::security_data::{
    DATA_OBSERVABILITY_NOT_SERVED, DATA_PRODUCT_BADGE_NOT_SERVED, DATA_SECURITY_NOT_SERVED,
};
use ou_domain_platform::workspace_routes::{
    ASK_TO_CONNECT_NOT_SERVED, ASK_TO_CONNECT_PERMISSION_MESSAGE, UNKNOWN_WORKSPACE,
    USER_GROUPS_NOT_SERVED, USER_GROUP_PERMISSION_MESSAGE,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";

/// `CommonAPI.assertAuthenticatedProjectMember` of someone not of the project.
const NOT_AUTHORIZED_FOR_PROJECT: &str = "You are not authorized to access this project's data.";

/// `DatabaseCommonInteractionPropsUtil.READ_ONLY_CREDENTIAL_MESSAGE`.
const READ_ONLY_CREDENTIAL: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";

/// `PermissionRefusalUtil.getMissingPermissionRefusal` of a read of
/// inventory items, as Node words it.
const INVENTORY_READ_REFUSED: &str = "You do not have permission to read inventory items. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Telemetry Admin, Telemetry Member, Telemetry Viewer, Read Inventory Item, Inventory Admin, Inventory Viewer.";

/// The same, of a read of the project's services.
const SERVICE_READ_REFUSED: &str = "You do not have permission to read services. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Service, Service Admin, Service Member, Service Viewer.";

/// What the security event reads refuse a caller who may not read them with.
const READ_EVENTS_REFUSED: &str =
    "Reading security events takes a Security role, or Project Owner or Project Admin.";

/// What a route answers: its status, and its body as JSON or as text.
#[derive(Debug, Clone, PartialEq)]
enum Answer {
    Json(StatusCode, Value),
    Text(StatusCode, String),
}

impl Answer {
    fn of(response: &HttpResponse) -> TestResult<Self> {
        let is_json = response
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json"));
        Ok(if is_json {
            Self::Json(response.status, response.json()?)
        } else {
            Self::Text(response.status, response.text()?)
        })
    }
}

/// Thrown to Node's error handler: `{ error }`.
fn thrown(status: StatusCode, message: &str) -> Answer {
    Answer::Json(status, json!({ "error": message }))
}

/// Sent by the route or its middleware: `{ message }`.
fn sent(status: StatusCode, message: &str) -> Answer {
    Answer::Json(status, json!({ "message": message }))
}

/// A refusal Node throws as a `BadDataException`: what a route not served
/// here answers a caller Node would let through.
fn not_served(message: &str) -> Answer {
    thrown(StatusCode::BAD_REQUEST, message)
}

/// `UserMiddleware.requireUserAuthentication`'s refusal of no one.
fn sign_in_required() -> Answer {
    sent(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED)
}

/// `assertCredentialsPresent`'s refusal of no one, thrown.
fn credentials_required() -> Answer {
    thrown(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED)
}

/// A refusal of a caller without the role: `NotAuthorizedException`, thrown.
fn not_authorized(message: &str) -> Answer {
    thrown(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// A route, and what each of four callers is told: a project owner (whom
/// Node lets through), no one, a member who holds no role, and the
/// project's API key.
struct Route {
    method: Method,
    uri: String,
    owner: Answer,
    anonymous: Answer,
    roleless: Answer,
    api_key: Answer,
}

impl Route {
    fn post(uri: impl Into<String>) -> RouteBuilder {
        RouteBuilder {
            method: Method::POST,
            uri: uri.into(),
        }
    }

    fn get(uri: impl Into<String>) -> RouteBuilder {
        RouteBuilder {
            method: Method::GET,
            uri: uri.into(),
        }
    }
}

struct RouteBuilder {
    method: Method,
    uri: String,
}

impl RouteBuilder {
    fn answers(self, owner: Answer, anonymous: Answer, roleless: Answer, api_key: Answer) -> Route {
        Route {
            method: self.method,
            uri: self.uri,
            owner,
            anonymous,
            roleless,
            api_key,
        }
    }
}

/// The callers each route is asked by, in one project.
struct Callers {
    project: String,
    owner: Vec<(&'static str, &'static str)>,
    roleless: Vec<(&'static str, &'static str)>,
    api_key: Vec<(&'static str, &'static str)>,
}

fn leak(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

fn callers() -> Callers {
    let project = leak(Uuid::new_v4().to_string());
    let owner = user_headers(leak(Uuid::new_v4().to_string()), project);
    let roleless = member_headers(leak(Uuid::new_v4().to_string()), project, "");
    let api_key = api_key_headers(project);
    Callers {
        project: project.to_string(),
        owner,
        roleless,
        api_key,
    }
}

/// Asks every route of `routes` as each caller, and holds each answer to
/// the one Node gives.
async fn assert_routes(router: &Router, callers: &Callers, routes: &[Route]) -> TestResult {
    for route in routes {
        for (who, headers, expected) in [
            ("an owner", callers.owner.as_slice(), &route.owner),
            ("no one", &[][..], &route.anonymous),
            (
                "a member with no role",
                callers.roleless.as_slice(),
                &route.roleless,
            ),
            (
                "the project's API key",
                callers.api_key.as_slice(),
                &route.api_key,
            ),
        ] {
            let response = send(router, route.method.clone(), &route.uri, headers, None).await?;
            assert_eq!(
                &Answer::of(&response)?,
                expected,
                "{} {} asked by {who}",
                route.method,
                route.uri
            );
        }
    }
    Ok(())
}

/// What `headers` are told by `method` `uri`, with `body`.
async fn ask(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> TestResult<Answer> {
    let response = match body {
        Some(body) => send_json(router, method, uri, headers, body).await?,
        None => send(router, method, uri, headers, None).await?,
    };
    Answer::of(&response)
}

/// A signed-in session of `user_id` in `project_id`, holding `rows`.
fn session_holding(
    user_id: &'static str,
    project_id: &'static str,
    rows: Vec<UserPermission>,
) -> Vec<(&'static str, &'static str)> {
    resolver().add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(ou_db_pg::PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver().set_user_tenant_permissions(
        user_id,
        project_id,
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// A master admin's session, as a member of `project_id` holding nothing.
fn master_admin_session(project_id: &'static str) -> TestResult<Vec<(&'static str, &'static str)>> {
    let user_id = leak(Uuid::new_v4().to_string());
    let headers = session_holding(user_id, project_id, Vec::new());
    let token = resolver().sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    })?;
    Ok(vec![
        ("authorization", leak(format!("Bearer {token}"))),
        headers[1],
    ])
}

/// `DashboardAPI`, `MattermostAPI`, `VideoCallConnectionAPI`, `TopologyAPI`
/// and the telemetry routes beside it.
#[tokio::test]
async fn the_dashboard_integration_and_topology_routes_refuse_as_node_then_as_not_served(
) -> TestResult {
    let (state, _) = common::platform();
    let router = common::router(state);
    let who = callers();

    let mattermost = || sent(StatusCode::BAD_REQUEST, MATTERMOST_NOT_SERVED);
    let mattermost_refused = |message: &str| sent(StatusCode::UNPROCESSABLE_ENTITY, message);
    let not_a_member = || not_authorized(NOT_AUTHORIZED_FOR_PROJECT);
    let traces_refused =
        || not_authorized("You do not have permission to read traces for this project.");
    let connect_refused = "You do not have permission to connect this project to Mattermost. Ask a Project Admin to connect it.";

    let mut routes = vec![
        Route::post("/api/dashboard/import/convert-query-with-ai").answers(
            not_served("Converting a query with OneUptime AI is not served by this OneUptime server yet."),
            sign_in_required(),
            not_authorized("Converting a query with OneUptime AI takes a role that can create dashboards."),
            not_a_member(),
        ),
        Route::post("/api/mattermost/teams").answers(
            mattermost(),
            sent(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED),
            mattermost_refused(connect_refused),
            mattermost_refused(NOT_AUTHORIZED_FOR_PROJECT),
        ),
        Route::post("/api/mattermost/connect").answers(
            mattermost(),
            sent(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED),
            mattermost_refused(connect_refused),
            mattermost_refused(NOT_AUTHORIZED_FOR_PROJECT),
        ),
        Route {
            method: Method::PUT,
            uri: "/api/mattermost/default-team".to_string(),
            owner: mattermost(),
            anonymous: sent(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED),
            roleless: mattermost_refused("You do not have permission to change this project's Mattermost settings. Ask a Project Admin to change the default team."),
            api_key: mattermost_refused(NOT_AUTHORIZED_FOR_PROJECT),
        },
        Route::post("/api/mattermost/channels/test").answers(
            mattermost(),
            sent(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED),
            mattermost_refused("You do not have permission to send test notifications in this project."),
            mattermost_refused(NOT_AUTHORIZED_FOR_PROJECT),
        ),
        Route::post("/api/mattermost/interactive").answers(
            Answer::Json(StatusCode::OK, json!({ "ephemeral_text": MATTERMOST_NOT_SERVED })),
            Answer::Json(StatusCode::OK, json!({ "ephemeral_text": MATTERMOST_NOT_SERVED })),
            Answer::Json(StatusCode::OK, json!({ "ephemeral_text": MATTERMOST_NOT_SERVED })),
            Answer::Json(StatusCode::OK, json!({ "ephemeral_text": MATTERMOST_NOT_SERVED })),
        ),
        Route::post("/api/mattermost/dialog").answers(
            Answer::Json(StatusCode::OK, json!({ "error": MATTERMOST_NOT_SERVED })),
            Answer::Json(StatusCode::OK, json!({ "error": MATTERMOST_NOT_SERVED })),
            Answer::Json(StatusCode::OK, json!({ "error": MATTERMOST_NOT_SERVED })),
            Answer::Json(StatusCode::OK, json!({ "error": MATTERMOST_NOT_SERVED })),
        ),
        Route::post("/api/video-call-connection/test").answers(
            not_served("Testing a video call connection is not served by this OneUptime server yet."),
            sign_in_required(),
            not_authorized("Project Owners, Project Admins and Settings Admins can test video call connections."),
            not_a_member(),
        ),
        Route::get("/api/video-call-connection/zoom-transcript-reconnect").answers(
            not_served("Finding the Zoom connections to reconnect is not served by this OneUptime server yet."),
            sign_in_required(),
            not_authorized("Only people who can read the project's settings can see which video call connections to reconnect."),
            not_a_member(),
        ),
        Route::post("/api/telemetry/service-dependency-timeseries").answers(
            not_served("Service dependency charts are not served by this OneUptime server yet."),
            credentials_required(),
            traces_refused(),
            not_served("Service dependency charts are not served by this OneUptime server yet."),
        ),
        Route::post("/api/telemetry/service-operational-status").answers(
            not_served("Service operational status is not served by this OneUptime server yet."),
            thrown(StatusCode::BAD_REQUEST, "Project not found in request"),
            not_authorized(SERVICE_READ_REFUSED),
            not_served("Service operational status is not served by this OneUptime server yet."),
        ),
        Route::post("/api/receiving-gaps").answers(
            not_served("Receiving gaps are not served by this OneUptime server yet."),
            credentials_required(),
            not_authorized("You do not have permission to read metrics for this project."),
            not_served("Receiving gaps are not served by this OneUptime server yet."),
        ),
        Route::post(format!("/api/rule-run/MonitorLabelRule/{}/run", Uuid::new_v4())).answers(
            not_served("Running a rule is not served by this OneUptime server yet."),
            credentials_required(),
            not_authorized(
                "You do not have permission to edit this rule, which running it requires.",
            ),
            not_served("Running a rule is not served by this OneUptime server yet."),
        ),
    ];
    for uri in [
        "/api/mattermost/sign-in-link",
        "/api/mattermost/connected-teams",
        "/api/mattermost/channels",
        "/api/mattermost/account-suggestion",
    ] {
        let builder = if uri.ends_with("sign-in-link") {
            Route::post(uri)
        } else {
            Route::get(uri)
        };
        routes.push(builder.answers(
            mattermost(),
            sent(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED),
            mattermost(),
            mattermost_refused(NOT_AUTHORIZED_FOR_PROJECT),
        ));
    }
    let inventory_refused = not_authorized(INVENTORY_READ_REFUSED);
    // Topology routes are now served: anonymous and roleless callers are still
    // refused in Node's words before body validation, while authorized owners
    // and API keys reach request validation (400 on an empty body).
    for (uri, empty_body_error) in [
        (
            "/api/telemetry/topology/service-map",
            "rangeStart must be an ISO 8601 date-time",
        ),
        (
            "/api/telemetry/topology/infrastructure",
            "rangeStart must be an ISO 8601 date-time",
        ),
        (
            "/api/telemetry/topology/infrastructure/collection",
            "rangeStart must be an ISO 8601 date-time",
        ),
        (
            "/api/telemetry/topology/infrastructure/collection-search",
            "types must be an array",
        ),
        (
            "/api/telemetry/topology/entity",
            "rangeStart must be an ISO 8601 date-time",
        ),
        (
            "/api/telemetry/topology/entity/connections",
            "rangeStart must be an ISO 8601 date-time",
        ),
        (
            "/api/telemetry/topology/entity/all-time",
            "entityKey must be a string",
        ),
        (
            "/api/telemetry/topology/entity/all-time/connections",
            "entityKey must be a string",
        ),
    ] {
        let bad_body = thrown(StatusCode::BAD_REQUEST, empty_body_error);
        routes.push(Route::post(uri).answers(
            bad_body.clone(),
            credentials_required(),
            inventory_refused.clone(),
            bad_body,
        ));
    }
    assert_routes(&router, &who, &routes).await?;

    let project = leak(who.project.clone());
    let signed_in_nowhere = vec![("authorization", bearer(leak(Uuid::new_v4().to_string())))];
    // Without a project: each in its own words.
    for (method, uri, expected) in [
        (
            Method::POST,
            "/api/telemetry/topology/service-map",
            thrown(
                StatusCode::BAD_REQUEST,
                "Project ID is required. Please pass the project ID in the 'tenantid' header.",
            ),
        ),
        (
            Method::GET,
            "/api/mattermost/connected-teams",
            sent(StatusCode::BAD_REQUEST, "Project ID is required"),
        ),
        (
            Method::POST,
            "/api/receiving-gaps",
            thrown(StatusCode::BAD_REQUEST, "Project not found in request"),
        ),
    ] {
        assert_eq!(
            ask(&router, method, uri, &signed_in_nowhere, None).await?,
            expected,
            "{uri}"
        );
    }
    // Someone signed in who is not of the project.
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/mattermost/teams",
            &outsider_headers(leak(Uuid::new_v4().to_string()), project),
            None
        )
        .await?,
        mattermost_refused(NOT_AUTHORIZED_FOR_PROJECT)
    );
    // An operational resource is read, and created, with its wildcard too.
    let wildcard_reader = member_headers(
        leak(Uuid::new_v4().to_string()),
        project,
        "ReadAllOperationalResources",
    );
    let mq_resp = ask(
        &router,
        Method::POST,
        "/api/telemetry/message-queues/topology",
        &wildcard_reader,
        None,
    )
    .await?;
    match mq_resp {
        Answer::Json(status, body) => {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["queues"], json!([]));
            assert_eq!(body["flows"], json!([]));
            assert_eq!(body["truncation"]["queues"], json!(false));
            assert_eq!(body["truncation"]["flows"], json!(false));
        }
        other => return Err(format!("expected JSON response, got {other:?}").into()),
    }
    let wildcard_creator = member_headers(
        leak(Uuid::new_v4().to_string()),
        project,
        "CreateAllOperationalResources",
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/dashboard/import/convert-query-with-ai",
            &wildcard_creator,
            None
        )
        .await?,
        not_served(
            "Converting a query with OneUptime AI is not served by this OneUptime server yet."
        )
    );
    // Services are an operational resource, which the wildcard reads;
    // inventory items are not.
    let operational = "/api/telemetry/service-operational-status";
    assert_eq!(
        ask(&router, Method::POST, operational, &wildcard_reader, None).await?,
        not_served("Service operational status is not served by this OneUptime server yet.")
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/telemetry/topology/service-map",
            &wildcard_reader,
            None
        )
        .await?,
        not_authorized(INVENTORY_READ_REFUSED)
    );
    // No one, naming a project, may not read its services.
    assert_eq!(
        ask(
            &router,
            Method::POST,
            operational,
            &[("tenantid", project)],
            None
        )
        .await?,
        thrown(
            StatusCode::UNAUTHORIZED,
            "Authenticated user or a valid API key is needed to read record of Service."
        )
    );
    // What the read asks after the table's grant is asked as well: a block
    // with no labels takes the services away from an owner.
    let blocked_owner = session_holding(
        leak(Uuid::new_v4().to_string()),
        project,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner"),
        ],
    );
    let refused = ask(&router, Method::POST, operational, &blocked_owner, None).await?;
    assert!(
        matches!(
            &refused,
            Answer::Json(StatusCode::UNPROCESSABLE_ENTITY, body) if body["error"].is_string()
        ),
        "{refused:?}"
    );
    // A credential Node refuses is refused before the route; a route with no
    // user middleware does not read it.
    let unknown_key = vec![("apikey", leak(Uuid::new_v4().to_string()))];
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/mattermost/teams",
            &unknown_key,
            None
        )
        .await?,
        thrown(StatusCode::BAD_REQUEST, "Invalid API Key")
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/mattermost/interactive",
            &unknown_key,
            None
        )
        .await?,
        Answer::Json(
            StatusCode::OK,
            json!({ "ephemeral_text": MATTERMOST_NOT_SERVED })
        )
    );
    // A master admin reads any project (served with empty topology for a fresh project).
    let range_start = (Utc::now() - Duration::hours(1)).to_rfc3339();
    let topo_resp = ask(
        &router,
        Method::POST,
        "/api/telemetry/topology/service-map",
        &master_admin_session(project)?,
        Some(&json!({ "rangeStart": range_start })),
    )
    .await?;
    match topo_resp {
        Answer::Json(status, body) => {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["formatVersion"], json!(1));
            assert_eq!(body["entities"], json!([]));
            assert_eq!(body["dependencies"], json!([]));
            assert_eq!(body["runsOn"], json!([]));
            assert_eq!(body["entityTruncation"], Value::Null);
            assert_eq!(body["dependencyTruncation"], Value::Null);
        }
        other => return Err(format!("expected JSON response, got {other:?}").into()),
    }
    Ok(())
}

/// The reads the routes refuse in Node's words name the permissions the
/// schema gives each model's reads, and the model as the schema does.
#[test]
fn the_reads_refused_in_nodes_words_name_the_schemas_readers() -> TestResult {
    let read = DatabaseRequestType::Read;
    for model in [
        &INVENTORY_ITEM_READ,
        &INVENTORY_ITEM_RELATIONSHIP_READ,
        &SERVICE_NAMES_READ,
    ] {
        let table = find_table(model.table).ok_or(model.table)?;
        let declared: BTreeSet<&str> = model.names().into_iter().collect();
        let schema: BTreeSet<&str> = RbacEngine::table_permissions(table, read)
            .iter()
            .copied()
            .collect();
        assert_eq!(declared, schema, "{}", model.table);
        assert_eq!(table.singular_name, model.singular_name);
    }
    let service = find_table("Service").ok_or("Service")?;
    let inventory = find_table("InventoryItem").ok_or("InventoryItem")?;
    assert_eq!(
        operational_wildcard_for(service, read),
        Some("ReadAllOperationalResources")
    );
    assert_eq!(operational_wildcard_for(inventory, read), None);
    Ok(())
}

/// A Data Observability route: a signed-in member (or, where Node allows
/// it, the project's API key) holding one of `permissions`.
fn data_observability(uri: &str, by_key: bool) -> Route {
    Route::post(uri).answers(
        not_served(DATA_OBSERVABILITY_NOT_SERVED),
        sign_in_required(),
        not_authorized("You do not have permission to do this in Data Observability."),
        if by_key {
            not_served(DATA_OBSERVABILITY_NOT_SERVED)
        } else {
            not_authorized(NOT_AUTHORIZED_FOR_PROJECT)
        },
    )
}

/// A Data Security route: a signed-in member holding one of its roles.
fn data_security(uri: &str) -> Route {
    Route::post(uri).answers(
        not_served(DATA_SECURITY_NOT_SERVED),
        sign_in_required(),
        not_authorized("You do not have permission to do this in Data Security."),
        not_authorized(NOT_AUTHORIZED_FOR_PROJECT),
    )
}

/// A route a signed-in member of the project calls (`assertAuthenticatedProjectMember`),
/// refusing one without the role in `refused`.
fn for_members(uri: &str, refused: Option<&str>, refusal: &str) -> Route {
    Route::post(uri).answers(
        not_served(refusal),
        sign_in_required(),
        refused.map_or_else(|| not_served(refusal), not_authorized),
        not_authorized(NOT_AUTHORIZED_FOR_PROJECT),
    )
}

/// A route a signed-in member or the project's API key calls
/// (`assertAuthenticatedProjectPrincipal`), refusing one without the role in
/// `refused`.
fn for_principals(uri: &str, refused: &str, refusal: &str) -> Route {
    Route::post(uri).answers(
        not_served(refusal),
        sign_in_required(),
        not_authorized(refused),
        not_served(refusal),
    )
}

/// `DetectionRuleAPI`, the security case, watchlist, campaign, blocklist,
/// connection and erasure routes, Data Observability and Data Security.
#[tokio::test]
async fn the_security_and_data_routes_refuse_as_node_then_as_not_served() -> TestResult {
    let (state, _) = common::platform();
    let router = common::router(state);
    let who = callers();
    let reading_events = "Reading security events is not served by this OneUptime server yet.";
    let campaigns = "Attack campaigns are not served by this OneUptime server yet.";
    let case = Uuid::new_v4();
    let id = Uuid::new_v4();

    let mut routes = vec![
        for_members(
            "/api/detection-rule/draft-with-ai",
            Some("Drafting a detection rule takes a role that can create detection rules."),
            "Drafting a detection rule with OneUptime AI is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/detection-rule/retrohunt",
            Some("Running a rule on past events takes a role that can read detection rules."),
            "Running a rule on past events is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/detection-rule/late-arrivals",
            Some("Seeing the events your rules did not check takes a role that can read detection rules."),
            "Reading the events your rules did not check is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/detection-rule/uncounted",
            Some("Seeing what your rules could not count takes a role that can read detection rules."),
            "Reading what your rules could not count is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/detection-rule/retention",
            None,
            "Reading how long security events are kept is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/security-case/incident-security",
            Some("Reading security cases takes a Security role, or Project Owner or Project Admin."),
            "Reading an incident's security cases is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/security-case/setup/status",
            Some("Reading how security is set up takes a Security role, or Project Owner or Project Admin."),
            "Reading how security is set up is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/security-case/setup/turn-on-recommended",
            Some("Turning on your logs as a security source takes Security Admin, or Project Owner or Project Admin."),
            "Turning on the recommended security setup is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/security-case/setup/test",
            Some("Running a test takes a role that can create security events."),
            "Running a security test is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/security-watchlist/import",
            Some("Importing values takes a role that can add values to watchlists."),
            "Importing values into a watchlist is not served by this OneUptime server yet.",
        ),
        Route::post("/api/security-watchlist/readers").answers(
            not_served("Reading which rules read a watchlist is not served by this OneUptime server yet."),
            credentials_required(),
            not_served("Reading which rules read a watchlist is not served by this OneUptime server yet."),
            not_authorized(NOT_AUTHORIZED_FOR_PROJECT),
        ),
        for_members(
            "/api/security-watchlist/read-now",
            Some("Reading a list from its address takes a role that can edit watchlists."),
            "Reading a list from its address is not served by this OneUptime server yet.",
        ),
        for_members("/api/security-event/attack-campaigns", Some(READ_EVENTS_REFUSED), campaigns),
        for_principals(
            "/api/security-automatic-response-policy/overview",
            "Reading automatic response policies takes a role that can read playbooks.",
            "Reading automatic response policies is not served by this OneUptime server yet.",
        ),
        for_principals(
            "/api/security-block/check",
            "Checking an address takes a role that can block addresses.",
            "Checking an address is not served by this OneUptime server yet.",
        ),
        for_members(
            &format!("/api/security-event-connection/{id}/crowdsec/lift-ban"),
            Some("Project Owners, Project Admins and Security Admins can lift CrowdSec's bans through a connection. Ask one of them, or lift it on the CrowdSec host."),
            "Lifting CrowdSec's bans is not served by this OneUptime server yet.",
        ),
        for_members(
            &format!("/api/security-event-connection/{id}/blocking/turn-on"),
            Some("Project Owners, Project Admins and Security Admins can turn blocking on and off."),
            "Turning blocking on and off is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/security-event-destination/test",
            Some("Testing a destination takes Security Admin, or Project Owner or Project Admin."),
            "Testing a destination is not served by this OneUptime server yet.",
        ),
        for_principals(
            "/api/security-protected-entity/automatic",
            "Reading what OneUptime protects takes a role that can read Protected Entities.",
            "Reading what OneUptime protects is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/security-trusted-proxies/automatic",
            None,
            "Finding your trusted proxies is not served by this OneUptime server yet.",
        ),
        for_members(
            "/api/security-log-lines/check",
            Some("Checking a log line takes a role that can read security events."),
            "Checking a log line is not served by this OneUptime server yet.",
        ),
        for_principals(
            "/api/security-user-erasure-request/progress",
            "Reading how far an erasure has got takes a role that can read Erasure Requests.",
            "Reading how far an erasure has got is not served by this OneUptime server yet.",
        ),
        Route::post("/api/data-security-actions/run").answers(
            not_served(DATA_SECURITY_NOT_SERVED),
            credentials_required(),
            not_served(DATA_SECURITY_NOT_SERVED),
            not_served(DATA_SECURITY_NOT_SERVED),
        ),
        for_members(
            "/api/data-security-custom-data-type/draft-with-ai",
            Some("Describing a data type takes a role that can create data types."),
            DATA_SECURITY_NOT_SERVED,
        ),
        Route::get(format!("/api/data-observability/data-products/{id}/badge?token=t")).answers(
            Answer::Text(StatusCode::INTERNAL_SERVER_ERROR, DATA_PRODUCT_BADGE_NOT_SERVED.to_string()),
            Answer::Text(StatusCode::INTERNAL_SERVER_ERROR, DATA_PRODUCT_BADGE_NOT_SERVED.to_string()),
            Answer::Text(StatusCode::INTERNAL_SERVER_ERROR, DATA_PRODUCT_BADGE_NOT_SERVED.to_string()),
            Answer::Text(StatusCode::INTERNAL_SERVER_ERROR, DATA_PRODUCT_BADGE_NOT_SERVED.to_string()),
        ),
    ];
    for uri in [
        "/api/security-event-connection/test".to_string(),
        "/api/security-event-connection/field-choices".to_string(),
        format!("/api/security-event-connection/{id}/run"),
    ] {
        routes.push(for_members(
            &uri,
            Some("Project Owners, Project Admins, and Security Admins can run connection diagnostics."),
            "Running connection diagnostics is not served by this OneUptime server yet.",
        ));
    }
    for uri in [
        "/api/security-case/entity-activity",
        "/api/security-case/connections",
        "/api/security-case/connections/telemetry",
        "/api/security-case/resource-security",
        "/api/security-case/resource-security-scope",
        "/api/security-case-context/story",
        "/api/security-case-context/impact",
        "/api/security-case-context/matches",
    ] {
        routes.push(for_members(uri, Some(READ_EVENTS_REFUSED), reading_events));
    }
    for action in [
        "block-check",
        "block",
        "network-check",
        "network-challenge",
        "of-case-address",
    ] {
        routes.push(for_members(
            &format!("/api/security-event/attack-campaigns/{action}"),
            Some(READ_EVENTS_REFUSED),
            campaigns,
        ));
    }
    for action in ["destinations", "for-values", "repeat-offenders"] {
        routes.push(for_principals(
            &format!("/api/security-block/{action}"),
            "Reading where the blocklist is enforced takes a role that can read the blocklist.",
            "Reading where the blocklist is enforced is not served by this OneUptime server yet.",
        ));
    }
    for uri in [
        "/api/security-block-cloud-waf/candidates".to_string(),
        "/api/security-block-cloud-waf/check-access".to_string(),
        format!("/api/security-block-cloud-waf/{id}/check"),
        format!("/api/security-block-cloud-waf/{id}/put-back"),
        format!("/api/security-block-cloud-waf/{id}/remove"),
    ] {
        routes.push(for_principals(
            &uri,
            "Adding, checking and removing a WAF takes a role that can change where the blocklist is enforced: Project Owner, Project Admin or Security Admin.",
            "Cloud WAFs are not served by this OneUptime server yet.",
        ));
    }
    for (uri, by_key) in [
        ("/api/data-observability/overview", false),
        ("/api/data-observability/issues", false),
        ("/api/data-observability/quality", false),
        ("/api/data-observability/watched-tables", false),
        ("/api/data-observability/stores", false),
        ("/api/data-observability/database-agents", false),
        ("/api/data-observability/circuit-breaker", true),
        ("/api/data-observability/attention/count", false),
        ("/api/data-observability/checks/health", false),
        ("/api/data-observability/bi-connections", false),
        ("/api/data-observability/stores/suggestions", false),
        ("/api/data-observability/stores/of-database-server", false),
        ("/api/data-observability/storage-paths", false),
        ("/api/data-observability/spend/summary", false),
        ("/api/data-observability/stores/connect", false),
        ("/api/data-observability/checks/suggest", false),
        ("/api/data-observability/checks/apply", true),
        ("/api/data-observability/tables/lineage/answer", true),
        ("/api/data-observability/pipelines/lineage", true),
        ("/api/data-observability/tables/freshness", true),
        ("/api/data-observability/tables/dashboards", false),
        ("/api/data-observability/tables/lineage", true),
        ("/api/data-observability/tables/sensitivity", false),
        ("/api/data-observability/tables/errors", false),
        ("/api/data-observability/tables/ai-apps", false),
        ("/api/data-observability/lineage/map", true),
        ("/api/data-observability/lineage/expand", true),
    ] {
        routes.push(data_observability(uri, by_key));
    }
    for (uri, by_key) in [
        (format!("/api/data-observability/storage-paths/{id}"), false),
        (
            format!("/api/data-observability/pipelines/{id}/circuit-breaker"),
            true,
        ),
        (
            format!("/api/data-observability/data-products/{id}/sync"),
            false,
        ),
        (
            format!("/api/data-observability/data-products/{id}/badge/reset"),
            false,
        ),
        (format!("/api/data-observability/stores/{id}/watch"), false),
        (
            format!("/api/data-observability/stores/{id}/collect-now"),
            false,
        ),
        (
            format!("/api/data-observability/stores/{id}/settings"),
            false,
        ),
        (format!("/api/data-observability/stores/{id}/update"), false),
        (format!("/api/data-observability/stores/{id}/remove"), false),
        (format!("/api/data-observability/stores/{id}/delete"), false),
        (
            format!("/api/data-observability/alerts/{id}/explanation"),
            false,
        ),
        (
            format!("/api/data-observability/alerts/{id}/feedback"),
            false,
        ),
        (format!("/api/data-observability/alerts/{id}/lineage"), true),
        (format!("/api/data-observability/checks/{id}/alert"), false),
        (
            format!("/api/data-observability/checks/{id}/run-now"),
            false,
        ),
        (
            format!("/api/data-observability/reconciliations/{id}/sync"),
            false,
        ),
        (
            format!("/api/data-observability/reconciliations/{id}/run-now"),
            false,
        ),
        (
            format!("/api/data-observability/bi-connections/{id}/sync"),
            false,
        ),
        (
            format!("/api/data-observability/bi-connections/{id}/refresh-alert"),
            false,
        ),
    ] {
        routes.push(data_observability(&uri, by_key));
    }
    for action in [
        "overview",
        "compliance",
        "resource-scope",
        "resource-compliance",
        "record-of-processing",
        "ai-input",
        "audit-evidence",
        "issue-groups",
    ] {
        routes.push(data_security(&format!("/api/data-security/{action}")));
    }
    for uri in [
        "/api/data-security/audit-evidence/draft".to_string(),
        "/api/data-security/audit-evidence/edit".to_string(),
        format!("/api/data-store/{id}/impact-assessment/draft"),
        format!("/api/data-store/{id}/impact-assessment/edit"),
        format!("/api/security-case/{case}/exposure-assessment"),
    ] {
        routes.push(data_security(&uri));
    }
    for action in [
        "record-field",
        "draft-record",
        "scan-now",
        "check-now",
        "respond",
        "declared",
        "response-actions",
        "impact-assessment",
    ] {
        routes.push(data_security(&format!("/api/data-store/{id}/{action}")));
    }
    for action in [
        "scrub",
        "scrub-impact",
        "drop-metric-impact",
        "drop-metric",
        "occurrences",
        "similar",
        "apply-to-similar",
    ] {
        routes.push(data_security(&format!(
            "/api/data-store-finding/{id}/{action}"
        )));
    }
    for action in [
        "explain",
        "analysis",
        "containment",
        "code-fix",
        "fix-with-ai",
        "fix-plan",
    ] {
        routes.push(data_security(&format!(
            "/api/data-security-issue/{id}/{action}"
        )));
    }
    for action in ["fix-plan", "fix"] {
        routes.push(data_security(&format!(
            "/api/data-security-issue-group/{id}/{action}"
        )));
    }
    for action in ["approve", "dismiss", "undo"] {
        routes.push(data_security(&format!(
            "/api/data-security-ai-proposal/{id}/{action}"
        )));
    }
    for action in ["assess", "draft", "edit", "people", "held-for", "read-logs"] {
        routes.push(data_security(&format!(
            "/api/security-case/{case}/exposure-assessment/{action}"
        )));
    }
    assert_routes(&router, &who, &routes).await?;

    let project = leak(who.project.clone());
    let fresh = || leak(Uuid::new_v4().to_string());

    // A block with no labels takes the table away, named with its team; a
    // check that holds the role refuses it in the route's words.
    let blocked = session_holding(
        fresh(),
        project,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner").with_team(fresh(), Some("Night Shift")),
        ],
    );
    assert_eq!(
        ask(&router, Method::POST, "/api/security-case/incident-security", &blocked, None).await?,
        not_authorized("You are not authorized to read Security Case because Project Owner is in the \"Night Shift\" team's permission block list.")
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/security-event/attack-campaigns",
            &blocked,
            None
        )
        .await?,
        not_authorized(READ_EVENTS_REFUSED)
    );
    let blocked_by_unnamed_team = session_holding(
        fresh(),
        project,
        vec![
            UserPermission::allow("SecurityAdmin"),
            UserPermission::block("SecurityAdmin"),
        ],
    );
    assert_eq!(
        ask(&router, Method::POST, "/api/security-block/check", &blocked_by_unnamed_team, None).await?,
        not_authorized("You are not authorized to create Block because Security Admin is in your team's permission block list.")
    );

    // A read-only key reads, and makes no change.
    let read_only = project_api_key_headers(project, true);
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/security-block/check",
            &read_only,
            None
        )
        .await?,
        not_authorized(READ_ONLY_CREDENTIAL)
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/security-block/destinations",
            &read_only,
            None
        )
        .await?,
        not_served(
            "Reading where the blocklist is enforced is not served by this OneUptime server yet."
        )
    );

    // The recommended setup asks for what it would turn on: each part
    // unless the body turns it off.
    let security_member = member_headers(fresh(), project, "SecurityMember");
    let turn_on = "/api/security-case/setup/turn-on-recommended";
    for (body, expected) in [
        (
            json!({}),
            not_authorized("Turning on your logs as a security source takes Security Admin, or Project Owner or Project Admin."),
        ),
        (
            json!({ "logs": false }),
            not_authorized("Turning on a playbook takes a role that can create playbooks."),
        ),
        (
            json!({ "logs": false, "playbook": false }),
            not_served("Turning on the recommended security setup is not served by this OneUptime server yet."),
        ),
        (
            json!({ "logs": "false", "playbook": false }),
            not_authorized("Turning on your logs as a security source takes Security Admin, or Project Owner or Project Admin."),
        ),
    ] {
        assert_eq!(
            ask(&router, Method::POST, turn_on, &security_member, Some(&body)).await?,
            expected,
            "{body}"
        );
    }
    assert_eq!(
        ask(
            &router,
            Method::POST,
            turn_on,
            &who.roleless,
            Some(&json!({ "logs": false, "detections": false, "playbook": false }))
        )
        .await?,
        not_served(
            "Turning on the recommended security setup is not served by this OneUptime server yet."
        )
    );
    let roleless_test_writer = member_headers(fresh(), project, "SecurityMember");
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/security-case/setup/test",
            &roleless_test_writer,
            None
        )
        .await?,
        not_served("Running a security test is not served by this OneUptime server yet.")
    );

    // A group's fix plan is for whoever reads issues; its fix, for whoever
    // reads them across the whole project.
    let labelled_admin = labelled_member_headers(fresh(), project, "SecurityAdmin");
    let plan = format!("/api/data-security-issue-group/{id}/fix-plan");
    let fix = format!("/api/data-security-issue-group/{id}/fix");
    let across_project =
        "Asking for a group's fix takes permission to read Data Security issues across the whole project.";
    assert_eq!(
        ask(&router, Method::POST, &plan, &labelled_admin, None).await?,
        not_served(DATA_SECURITY_NOT_SERVED)
    );
    assert_eq!(
        ask(&router, Method::POST, &fix, &labelled_admin, None).await?,
        not_authorized(across_project)
    );
    let blocked_on_some_labels = session_holding(
        fresh(),
        project,
        vec![
            UserPermission::allow("SecurityAdmin"),
            UserPermission::block("SecurityAdmin").with_labels([Uuid::new_v4().to_string()]),
        ],
    );
    assert_eq!(
        ask(&router, Method::POST, &fix, &blocked_on_some_labels, None).await?,
        not_authorized(across_project)
    );
    let issue_editor = member_headers(fresh(), project, "EditDataSecurityIssue");
    assert_eq!(
        ask(&router, Method::POST, &plan, &issue_editor, None).await?,
        not_authorized("You do not have permission to do this in Data Security.")
    );
    assert_eq!(
        ask(&router, Method::POST, &fix, &issue_editor, None).await?,
        not_authorized(across_project)
    );
    let issue_reader_editor = member_headers(
        fresh(),
        project,
        "EditDataSecurityIssue,ReadDataSecurityIssue",
    );
    assert_eq!(
        ask(&router, Method::POST, &plan, &issue_reader_editor, None).await?,
        not_served(DATA_SECURITY_NOT_SERVED)
    );
    assert_eq!(
        ask(&router, Method::POST, &fix, &issue_reader_editor, None).await?,
        not_served(DATA_SECURITY_NOT_SERVED)
    );
    let viewer_of_issue_groups = member_headers(fresh(), project, "SecurityViewer,EditDataStore");
    assert_eq!(
        ask(&router, Method::POST, &plan, &viewer_of_issue_groups, None).await?,
        not_served(DATA_SECURITY_NOT_SERVED)
    );
    let plan_without_issues = member_headers(fresh(), project, "ReadDataSecurityAiProposal");
    assert_eq!(
        ask(&router, Method::POST, &plan, &plan_without_issues, None).await?,
        not_authorized("You do not have permission to do this in Data Security.")
    );

    // A master admin holds every role.
    let master = master_admin_session(project)?;
    for uri in [
        "/api/security-automatic-response-policy/overview".to_string(),
        "/api/data-observability/overview".to_string(),
        fix.clone(),
    ] {
        let answer = ask(&router, Method::POST, &uri, &master, None).await?;
        assert!(
            matches!(&answer, Answer::Json(StatusCode::BAD_REQUEST, _)),
            "{uri}: {answer:?}"
        );
    }

    // An action none of Node's routes is: a path Node does not serve.
    for uri in [
        "/api/data-observability/everything".to_string(),
        format!("/api/data-store/{id}/everything"),
        "/api/security-case/setup/everything".to_string(),
    ] {
        assert_eq!(
            ask(&router, Method::POST, &uri, &who.owner, None).await?,
            sent(StatusCode::NOT_FOUND, &format!("Page not found - {uri}")),
            "{uri}"
        );
    }
    Ok(())
}

/// `StatusPageAPI`'s, `ScheduledMaintenanceAPI`'s and
/// `ScheduledMaintenanceExternalCalendarAPI`'s routes.
#[tokio::test]
async fn the_status_page_and_maintenance_routes_refuse_as_node_then_as_not_served() -> TestResult {
    let (state, _) = common::platform();
    let router = common::router(state);
    let who = callers();

    let routes = vec![
        Route::post("/api/status-page/listing-monitors").answers(
            not_served("Finding the status pages that list a monitor is not served by this OneUptime server yet."),
            sign_in_required(),
            not_served("Finding the status pages that list a monitor is not served by this OneUptime server yet."),
            not_served("Finding the status pages that list a monitor is not served by this OneUptime server yet."),
        ),
        Route::post("/api/status-page/test-email-report").answers(
            not_served("Sending a status page's report is not served by this OneUptime server yet."),
            sign_in_required(),
            not_authorized("You do not have permission to send this status page's report."),
            not_authorized(NOT_AUTHORIZED_FOR_PROJECT),
        ),
        Route::post(format!("/api/scheduled-maintenance/generate-note-from-ai/{}", Uuid::new_v4())).answers(
            not_served("Drafting a note with OneUptime AI is not served by this OneUptime server yet."),
            sign_in_required(),
            thrown(
                StatusCode::BAD_REQUEST,
                "You do not have permission to generate notes for this scheduled maintenance.",
            ),
            not_served("Drafting a note with OneUptime AI is not served by this OneUptime server yet."),
        ),
        Route::post(format!("/api/scheduled-maintenance-external-calendar/{}/read-now", Uuid::new_v4())).answers(
            not_served("Reading an external calendar now is not served by this OneUptime server yet."),
            credentials_required(),
            not_served("Reading an external calendar now is not served by this OneUptime server yet."),
            not_served("Reading an external calendar now is not served by this OneUptime server yet."),
        ),
    ];
    assert_routes(&router, &who, &routes).await?;

    let project = leak(who.project.clone());
    // Whoever may write a note may have one drafted; a master admin too.
    let note_writer = member_headers(
        leak(Uuid::new_v4().to_string()),
        project,
        "CreateScheduledMaintenancePublicNote",
    );
    let generate = format!(
        "/api/scheduled-maintenance/generate-note-from-ai/{}",
        Uuid::new_v4()
    );
    for headers in [note_writer, master_admin_session(project)?] {
        assert_eq!(
            ask(&router, Method::POST, &generate, &headers, None).await?,
            not_served(
                "Drafting a note with OneUptime AI is not served by this OneUptime server yet."
            )
        );
    }
    // A status page's report is sent by whoever may edit the page.
    let page_editor = member_headers(
        leak(Uuid::new_v4().to_string()),
        project,
        "EditProjectStatusPage",
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/status-page/test-email-report",
            &page_editor,
            None
        )
        .await?,
        not_served("Sending a status page's report is not served by this OneUptime server yet.")
    );
    Ok(())
}

/// `WorkspaceNotificationRuleAPI`'s and `WorkspaceNotificationSummaryAPI`'s
/// test sends, `WorkspaceAskToConnectAPI`'s ask and `WorkspaceUserGroupAPI`.
#[tokio::test]
async fn the_workspace_routes_refuse_as_node_then_as_not_served() -> TestResult {
    let (state, _) = common::platform();
    let router = common::router(state);
    let who = callers();

    let not_a_member = || not_authorized(NOT_AUTHORIZED_FOR_PROJECT);
    let test_refused =
        || not_authorized("You do not have permission to send test notifications in this project.");
    let user_groups = || not_served(USER_GROUPS_NOT_SERVED);
    let unknown_workspace = || thrown(StatusCode::BAD_REQUEST, UNKNOWN_WORKSPACE);

    let mut routes =
        vec![
        Route::post(format!(
            "/api/workspace-notification-rule/test/{}",
            Uuid::new_v4()
        ))
        .answers(
            not_served(
                "Testing a workspace notification rule is not served by this OneUptime server yet.",
            ),
            credentials_required(),
            test_refused(),
            not_a_member(),
        ),
        Route::post(format!(
            "/api/workspace-notification-summary/test/{}",
            Uuid::new_v4()
        ))
        .answers(
            not_served("Testing a workspace summary is not served by this OneUptime server yet."),
            credentials_required(),
            test_refused(),
            not_a_member(),
        ),
        Route::post("/api/workspace-ask-to-connect/Slack").answers(
            not_served(ASK_TO_CONNECT_NOT_SERVED),
            sign_in_required(),
            not_authorized(ASK_TO_CONNECT_PERMISSION_MESSAGE),
            not_a_member(),
        ),
        Route::post("/api/workspace-ask-to-connect/MicrosoftTeams").answers(
            not_served(ASK_TO_CONNECT_NOT_SERVED),
            sign_in_required(),
            not_authorized(ASK_TO_CONNECT_PERMISSION_MESSAGE),
            not_a_member(),
        ),
        // The workspace is read before the caller.
        Route::post("/api/workspace-ask-to-connect/Mattermost").answers(
            unknown_workspace(),
            sign_in_required(),
            unknown_workspace(),
            unknown_workspace(),
        ),
        // The groups of a schedule are read by a member or an API key.
        Route::get(format!(
            "/api/workspace-user-group/schedule/{}",
            Uuid::new_v4()
        ))
        .answers(user_groups(), sign_in_required(), user_groups(), user_groups()),
        Route::get("/api/workspace-user-group/available?workspaceType=Slack").answers(
            user_groups(),
            sign_in_required(),
            not_authorized(USER_GROUP_PERMISSION_MESSAGE),
            user_groups(),
        ),
    ];
    for change in [
        "/api/workspace-user-group/connect".to_string(),
        "/api/workspace-user-group/disconnect".to_string(),
        format!("/api/workspace-user-group/sync/{}", Uuid::new_v4()),
    ] {
        routes.push(Route::post(change).answers(
            user_groups(),
            sign_in_required(),
            not_authorized(USER_GROUP_PERMISSION_MESSAGE),
            user_groups(),
        ));
    }
    assert_routes(&router, &who, &routes).await?;

    // A read-only API key may read a schedule's groups, but not change them
    // or send a test.
    let read_only = project_api_key_headers(leak(who.project.clone()), true);
    let read_only_refused = || not_authorized(READ_ONLY_CREDENTIAL);
    for (method, uri, expected) in [
        (
            Method::GET,
            format!("/api/workspace-user-group/schedule/{}", Uuid::new_v4()),
            user_groups(),
        ),
        (
            Method::GET,
            "/api/workspace-user-group/available".to_string(),
            read_only_refused(),
        ),
        (
            Method::POST,
            "/api/workspace-user-group/connect".to_string(),
            read_only_refused(),
        ),
    ] {
        assert_eq!(
            ask(&router, method.clone(), &uri, &read_only, None).await?,
            expected,
            "{method} {uri} asked by a read-only API key"
        );
    }

    // A member who may create a rule, but not a summary, may test only the
    // rule; neither on a credential that may not make changes.
    let rule_editor = member_headers(
        leak(Uuid::new_v4().to_string()),
        leak(who.project.clone()),
        "CreateWorkspaceNotificationRule",
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            &format!("/api/workspace-notification-rule/test/{}", Uuid::new_v4()),
            &rule_editor,
            None
        )
        .await?,
        not_served(
            "Testing a workspace notification rule is not served by this OneUptime server yet."
        )
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            &format!(
                "/api/workspace-notification-summary/test/{}",
                Uuid::new_v4()
            ),
            &rule_editor,
            None
        )
        .await?,
        test_refused()
    );

    // A Project Admin may ask everybody too.
    let admin = member_headers(
        leak(Uuid::new_v4().to_string()),
        leak(who.project.clone()),
        "ProjectAdmin",
    );
    assert_eq!(
        ask(
            &router,
            Method::POST,
            "/api/workspace-ask-to-connect/Slack",
            &admin,
            None
        )
        .await?,
        not_served(ASK_TO_CONNECT_NOT_SERVED)
    );
    Ok(())
}
