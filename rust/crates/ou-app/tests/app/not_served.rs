//! The routes of the tables this server does not serve yet answer that they
//! are not served, as Node answers a request it refuses: every route of a
//! table not served at all, and of a table served in part the routes of the
//! operations not served yet. Every other route is answered as before.

use axum::http::Method;
use axum::routing::{get, post, put};
use axum::Router;
use ou_app::not_served::{
    not_served_message, refuse, refuse_under, NotServedTable, Operation, EVERY_OPERATION,
    NOT_SERVED,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Value};

use crate::support::{post_json, request, send, Answer, TestResult};

/// A record's id, in a path.
const ID: &str = "0198c2a0-7d6e-7000-8000-000000000001";

/// The incidents' routes, under `/api`.
const INCIDENTS: &str = "/api/incident";

/// Routes as `BaseApiRouter` mounts them under `/api`: a table's path, and
/// the paths under it.
fn crud_routes() -> Router {
    Router::new()
        .route("/api/incident", post(|| async { "created" }))
        .route("/api/incident/get-list", post(|| async { "incidents" }))
        .route(
            "/api/incident/{id}/get-item",
            post(|| async { "an incident" }),
        )
        .route("/api/incident-state/get-list", post(|| async { "states" }))
        .route("/api/monitor/get-list", post(|| async { "monitors" }))
}

/// Every route `BaseApiRouter` mounts for a table, at the table's path
/// `base`, each answering that it is served.
fn every_crud_route(base: &str) -> Router {
    let served = || async { "served" };
    Router::new()
        .route(base, post(served))
        .route(&format!("{base}/get-list"), get(served).post(served))
        .route(&format!("{base}/count"), post(served))
        .route(&format!("{base}/count-by-group"), post(served))
        .route(&format!("{base}/{{id}}/get-item"), get(served).post(served))
        .route(&format!("{base}/{{id}}"), put(served).delete(served))
        .route(&format!("{base}/{{id}}/update-item"), post(served))
        .route(&format!("{base}/{{id}}/delete-item"), post(served))
        .route(
            &format!("{base}/{{id}}/markdown-files"),
            get(served).post(served),
        )
        .route(&format!("{base}/record-ownership"), post(served))
        .route(&format!("{base}/{{id}}/move"), post(served))
}

/// A request for each of [`every_crud_route`] at `base`, with the operation
/// it is of: none for `record-ownership`.
fn crud_requests(base: &str) -> Vec<(Method, String, Option<Operation>)> {
    vec![
        (Method::POST, base.to_string(), Some(Operation::Create)),
        (
            Method::GET,
            format!("{base}/get-list"),
            Some(Operation::List),
        ),
        (
            Method::POST,
            format!("{base}/get-list"),
            Some(Operation::List),
        ),
        (
            Method::POST,
            format!("{base}/count"),
            Some(Operation::Count),
        ),
        (
            Method::POST,
            format!("{base}/count-by-group"),
            Some(Operation::Count),
        ),
        (
            Method::GET,
            format!("{base}/{ID}/get-item"),
            Some(Operation::Get),
        ),
        (
            Method::POST,
            format!("{base}/{ID}/get-item"),
            Some(Operation::Get),
        ),
        (
            Method::GET,
            format!("{base}/{ID}/markdown-files"),
            Some(Operation::Get),
        ),
        (
            Method::POST,
            format!("{base}/{ID}/markdown-files"),
            Some(Operation::Get),
        ),
        (Method::PUT, format!("{base}/{ID}"), Some(Operation::Update)),
        (
            Method::POST,
            format!("{base}/{ID}/update-item"),
            Some(Operation::Update),
        ),
        (
            Method::POST,
            format!("{base}/{ID}/move"),
            Some(Operation::Update),
        ),
        (
            Method::DELETE,
            format!("{base}/{ID}"),
            Some(Operation::Delete),
        ),
        (
            Method::POST,
            format!("{base}/{ID}/delete-item"),
            Some(Operation::Delete),
        ),
        (Method::POST, format!("{base}/record-ownership"), None),
    ]
}

/// What the incidents' routes answer while they are not served.
fn incident_not_served() -> Value {
    json!({ "message": "Incident is not served by this OneUptime server yet." })
}

/// Whether `answer` is the route's own: served.
fn is_served(answer: &Answer) -> bool {
    (answer.status.as_u16(), answer.body.as_str()) == (200, "served")
}

#[tokio::test]
async fn the_routes_of_a_table_not_served_answer_that_it_is_not_served() -> TestResult {
    // A name that is no table, and a table without CRUD routes, refuse
    // nothing.
    let router = refuse(
        crud_routes(),
        "/api",
        &[
            NotServedTable::whole("Incident"),
            NotServedTable::whole("NoSuchTable"),
            NotServedTable::whole("AcmeCertificate"),
        ],
    );
    for uri in [
        "/api/incident".to_string(),
        "/api/incident/get-list".to_string(),
        format!("/api/incident/{ID}/get-item"),
    ] {
        let answer = post_json(&router, &uri, &json!({}), &[]).await?;
        assert_eq!(answer.status, 400, "{uri}");
        assert_eq!(answer.json()?, incident_not_served(), "{uri}");
    }
    // A table whose path begins with the refused one's is served.
    let states = post_json(&router, "/api/incident-state/get-list", &json!({}), &[]).await?;
    assert_eq!(
        (states.status.as_u16(), states.body.as_str()),
        (200, "states")
    );
    let monitors = post_json(&router, "/api/monitor/get-list", &json!({}), &[]).await?;
    assert_eq!(
        (monitors.status.as_u16(), monitors.body.as_str()),
        (200, "monitors")
    );
    Ok(())
}

#[tokio::test]
async fn a_table_served_in_part_refuses_the_routes_of_its_operations_not_served() -> TestResult {
    for refused in EVERY_OPERATION {
        let table = NotServedTable::only("Incident", std::slice::from_ref(refused));
        let router = refuse(every_crud_route(INCIDENTS), "/api", &[table]);
        for (method, uri, operation) in crud_requests(INCIDENTS) {
            let answer = send(&router, request(method.clone(), &uri, &[])?).await?;
            // The operation's routes are refused, and `record-ownership`,
            // which is of none, while any operation of the table is.
            if operation.is_none_or(|operation| operation == *refused) {
                assert_eq!(answer.status, 400, "{refused:?}: {method} {uri}");
                assert_eq!(
                    answer.json()?,
                    incident_not_served(),
                    "{refused:?}: {method} {uri}"
                );
            } else {
                assert!(
                    is_served(&answer),
                    "{refused:?}: {method} {uri}: {answer:?}"
                );
            }
        }
    }
    // A table with no operation not served is served whole.
    let router = refuse(
        every_crud_route(INCIDENTS),
        "/api",
        &[NotServedTable::only("Incident", &[])],
    );
    for (method, uri, _) in crud_requests(INCIDENTS) {
        let answer = send(&router, request(method.clone(), &uri, &[])?).await?;
        assert!(is_served(&answer), "{method} {uri}: {answer:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_router_nested_under_the_api_refuses_its_routes_under_a_table_not_served() -> TestResult {
    // The incidents, AI, platform and core routers are nested under /api, as
    // Node's BaseAPI mounts them: they refuse alike, from the whole path.
    let nested = || {
        Router::new()
            .route("/incident/active/count", post(|| async { "counted" }))
            .route("/incident/{id}", put(|| async { "put" }))
            .route("/who-is-told/draft", post(|| async { "drafted" }))
    };
    // None of their routes is a CRUD route, whatever its path: under a
    // table's path, each is refused while any operation of the table is.
    let router = refuse_under(
        Router::new().nest("/api", nested()),
        "/api",
        &[NotServedTable::only("Incident", &[Operation::Count])],
    );
    let counted = post_json(&router, "/api/incident/active/count", &json!({}), &[]).await?;
    assert_eq!(counted.status, 400, "{}", counted.body);
    assert_eq!(counted.json()?, incident_not_served());
    let put = send(
        &router,
        request(Method::PUT, &format!("/api/incident/{ID}"), &[])?,
    )
    .await?;
    assert_eq!(put.status, 400, "{}", put.body);
    assert_eq!(put.json()?, incident_not_served());
    let drafted = post_json(&router, "/api/who-is-told/draft", &json!({}), &[]).await?;
    assert_eq!(
        (drafted.status.as_u16(), drafted.body.as_str()),
        (200, "drafted")
    );
    // With none of the table's operations refused, they are served.
    let router = refuse_under(
        Router::new().nest("/api", nested()),
        "/api",
        &[NotServedTable::only("Incident", &[])],
    );
    let counted = post_json(&router, "/api/incident/active/count", &json!({}), &[]).await?;
    assert_eq!(
        (counted.status.as_u16(), counted.body.as_str()),
        (200, "counted")
    );
    Ok(())
}

#[tokio::test]
async fn runners_are_refused_create_and_update_until_they_run_nodes_runner_service_checks(
) -> TestResult {
    let runners = "/api/runner";
    let router = refuse(every_crud_route(runners), "/api", NOT_SERVED);
    for (method, uri, operation) in crud_requests(runners) {
        let answer = send(&router, request(method.clone(), &uri, &[])?).await?;
        // `record-ownership`, which is of no operation, is refused while any
        // operation of the table is.
        if matches!(
            operation,
            None | Some(Operation::Create | Operation::Update)
        ) {
            assert_eq!(answer.status, 400, "{method} {uri}");
            assert_eq!(
                answer.json()?,
                json!({ "message": "Runner is not served by this OneUptime server yet." }),
                "{method} {uri}"
            );
        } else {
            assert!(is_served(&answer), "{method} {uri}: {answer:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn users_sessions_and_global_sso_are_refused_the_writes_nodes_services_check() -> TestResult {
    // Each table's path, its name, and the operations Node's service runs
    // hooks on: UserService's, UserSessionService's and GlobalSsoService's.
    let tables: [(&str, &str, &[Operation]); 3] = [
        (
            "/api/user",
            "User",
            &[Operation::Create, Operation::Update, Operation::Delete],
        ),
        (
            "/api/user-session",
            "User Session",
            &[Operation::Update, Operation::Delete],
        ),
        (
            "/api/global-sso",
            "Global SSO",
            &[Operation::Create, Operation::Update, Operation::Delete],
        ),
    ];
    for (base, name, refused) in tables {
        let router = refuse(every_crud_route(base), "/api", NOT_SERVED);
        for (method, uri, operation) in crud_requests(base) {
            let answer = send(&router, request(method.clone(), &uri, &[])?).await?;
            // `record-ownership`, which is of no operation, is refused while
            // any operation of the table is.
            if operation.is_none_or(|operation| refused.contains(&operation)) {
                assert_eq!(answer.status, 400, "{method} {uri}");
                assert_eq!(
                    answer.json()?,
                    json!({ "message": not_served_message(name) }),
                    "{method} {uri}"
                );
            } else {
                assert!(is_served(&answer), "{method} {uri}: {answer:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn every_table_not_served_is_a_postgresql_table_with_crud_routes() -> TestResult {
    for entry in NOT_SERVED {
        let table = entry.table;
        let descriptor =
            find_pg_table(table).ok_or_else(|| format!("{table} is no PostgreSQL table"))?;
        if descriptor.crud_api_path.is_none() {
            return Err(format!("{table} has no CRUD routes to refuse").into());
        }
        // Each entry refuses an operation, each once: a table served whole
        // leaves the list.
        let operations = entry.operations;
        assert!(!operations.is_empty(), "{table} refuses no operation");
        for (index, operation) in operations.iter().enumerate() {
            assert!(
                !operations[..index].contains(operation),
                "{table} names {operation:?} twice"
            );
        }
    }
    // Sorted, each once, so a table is found and taken out at a glance.
    assert!(NOT_SERVED
        .windows(2)
        .all(|pair| pair[0].table < pair[1].table));
    assert_eq!(
        NotServedTable::whole("Incident").operations,
        EVERY_OPERATION
    );
    assert_eq!(
        not_served_message("API Key"),
        "API Key is not served by this OneUptime server yet."
    );
    Ok(())
}
