//! OneUptime Health's live dashboards and its query console on a server without the Enterprise
//! Edition, whose module serves these addresses: each says why there is no answer, after the
//! sign-in check its Enterprise route has.

use crate::answers::{exception_answer, request_id};
use crate::master_admin_auth::{require_master_admin_or_api_key, require_master_admin_session};
use crate::AdminState;
use axum::http::HeaderMap;
use axum::middleware::from_fn_with_state;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use ou_db_pg::enterprise_features::COMMUNITY_EDITION_MESSAGE;
use ou_wire::ExceptionCode;

/// What a master admin reads, and a script with the master API key.
const DASHBOARDS: [&str; 8] = [
    "/api/admin/health/overview",
    "/api/admin/health/queues",
    "/api/admin/health/queues/{queue_name}/failed-jobs",
    "/api/admin/health/redis",
    "/api/admin/health/clickhouse-cluster",
    "/api/admin/health/clickhouse-telemetry-ingestion",
    "/api/admin/health/clickhouse-telemetry-ingestion-by-project",
    "/api/admin/health/postgres-cluster",
];

/// The query console: a signed-in master admin's alone.
const QUERY_CONSOLE: [&str; 3] = [
    "/api/admin/health/query/postgres",
    "/api/admin/health/query/clickhouse",
    "/api/admin/health/query/redis",
];

async fn not_in_this_edition(headers: HeaderMap) -> Response {
    exception_answer(
        ExceptionCode::PaymentRequiredException,
        COMMUNITY_EDITION_MESSAGE,
        &request_id(&headers),
    )
}

/// The addresses, for a server that has no Enterprise module to serve them.
pub fn routes(state: AdminState) -> Router {
    let dashboards = DASHBOARDS.iter().fold(Router::new(), |router, path| {
        router.route(path, get(not_in_this_edition))
    });
    let dashboards = dashboards.route_layer(from_fn_with_state(
        state.clone(),
        require_master_admin_or_api_key,
    ));
    // The statements it shows are for a master admin who is signed in.
    let activity = Router::new().route(
        "/api/admin/health/postgres-activity",
        get(not_in_this_edition),
    );
    let signed_in = QUERY_CONSOLE.iter().fold(activity, |router, path| {
        router.route(path, post(not_in_this_edition))
    });
    dashboards.merge(signed_in.route_layer(from_fn_with_state(state, require_master_admin_session)))
}
