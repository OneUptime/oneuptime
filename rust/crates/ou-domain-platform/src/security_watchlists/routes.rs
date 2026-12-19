//! The Watchlists pages' routes beside the table's own (`SecurityWatchlistAPI`):
//!
//! - `POST /security-watchlist/import`: values from a file or a paste, added to a list the team
//!   keeps or replacing what it holds. An import adds values, so it takes the permission to add
//!   them - and, to replace a list, to remove them; the list is read as the caller, so a list they
//!   cannot read is not found. What it did comes back: how many values were added, removed and
//!   already there, and the lines it left out.
//! - `POST /security-watchlist/readers`: what reads each of the project's lists - its rules,
//!   Security Events monitors and hunts (#12433) - as the member may read them.
//! - `POST /security-watchlist/read-now`: a list read from an address, read at once rather than at
//!   its next turn. It changes what a list holds as its schedule would, so it takes the permission
//!   to edit watchlists; what it did - or why it could not - comes back, and is recorded on the
//!   list as a scheduled read's is.
//!
//! Each asks first what Node's route asks of its caller, in Node's words ([`crate::unserved`]),
//! and answers what goes wrong as Node's error handler answers what a route throws.

use super::import::{import_values, ImportMode, ImportRequest};
use super::readers::find_readers;
use crate::custom_domain_readiness::no_cache_json;
use crate::served_route::{answer, failed, Call};
use crate::service_map_details::request_id_of;
use crate::state::PlatformDomainState;
use crate::unserved::{first_refusal, Check, Envelope, Model, Permissions, Unserved};
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DatabaseRequestType;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// What a caller Node's checks let through was told before the import was served; now only a
/// server composed without its database service answers it.
pub(crate) const IMPORT_NOT_SERVED: &str =
    "Importing values into a watchlist is not served by this OneUptime server yet.";
/// The same, of the readers.
pub(crate) const READERS_NOT_SERVED: &str =
    "Reading which rules read a watchlist is not served by this OneUptime server yet.";
/// The same, of Read Now.
pub(crate) const READ_NOW_NOT_SERVED: &str =
    "Reading a list from its address is not served by this OneUptime server yet.";

/// `POST /security-watchlist/import`: signed in, Security Events on, a member of the project, who
/// may add values to watchlists.
pub(crate) const IMPORT: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Member,
        Check::CanCreate(
            "SecurityWatchlistItem",
            "Importing values takes a role that can add values to watchlists.",
        ),
    ],
    IMPORT_NOT_SERVED,
);

/// What replacing a list asks besides: that they may remove its values.
static REPLACE: [Check; 1] = [Check::Permitted(
    Permissions::Of(
        Model::Table("SecurityWatchlistItem"),
        DatabaseRequestType::Delete,
    ),
    "Replacing a list takes a role that can remove values from watchlists.",
)];

/// `POST /security-watchlist/readers`: Security Events on and a member of the project. The route
/// has no sign-in middleware of its own: the member check is its sign-in.
pub(crate) const READERS: Unserved = Unserved::thrown(
    &[Check::ProductOn(ProductKey::SecurityEvents), Check::Member],
    READERS_NOT_SERVED,
);

/// `POST /security-watchlist/read-now`: signed in, Security Events on, a member of the project,
/// who may edit watchlists.
pub(crate) const READ_NOW: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Member,
        Check::Permitted(
            Permissions::Of(
                Model::Table("SecurityWatchlist"),
                DatabaseRequestType::Update,
            ),
            "Reading a list from its address takes a role that can edit watchlists.",
        ),
    ],
    READ_NOW_NOT_SERVED,
);

/// The three routes, each on its own path: `/security-watchlist/:id` is the table's own.
pub(crate) fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/security-watchlist/import", post(post_import))
        .route("/security-watchlist/readers", post(post_readers))
        .route("/security-watchlist/read-now", post(post_read_now))
}

/// `POST /security-watchlist/import`: `{ securityWatchlistId, mode?: "add" | "replace", text }`.
async fn post_import(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    static GUARD: Unserved = IMPORT;
    let params = HashMap::new();
    let call = match Call::begin(&GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let request_id = request_id_of(&headers);
    let watchlist_id = match call.body_id(
        "securityWatchlistId",
        "Choose the watchlist to import into.",
    ) {
        Ok(id) => id,
        Err(error) => return failed(error, request_id),
    };
    let mode = ImportMode::of(call.body.get("mode"));
    if mode == ImportMode::Replace {
        if let Some(refused) = first_refusal(
            &REPLACE,
            Envelope::Thrown,
            &state,
            &headers,
            &params,
            &call.body,
        )
        .await
        {
            return refused;
        }
    }
    let text = call
        .body
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let summary = import_values(
        &call.service,
        &call.pool,
        ImportRequest {
            watchlist_id,
            text,
            mode,
            props: &call.props,
            from_url: false,
            now: call.now,
            parsed: None,
        },
    )
    .await;
    answer(summary.map(|summary| summary.to_json()), request_id)
}

/// `POST /security-watchlist/readers`: `{ lists: [{ key, readers: [{ kind, id, name }] }] }`,
/// never kept by a cache.
async fn post_readers(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    static GUARD: Unserved = READERS;
    let call = match Call::begin(&GUARD, &state, &headers, &HashMap::new(), &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    match find_readers(&call.service, &call.project_id.to_string(), &call.props).await {
        Ok(readers) => no_cache_json(readers.to_json()),
        Err(error) => failed(error, request_id_of(&headers)),
    }
}

/// `POST /security-watchlist/read-now`: `{ securityWatchlistId }`, answered `{ error,
/// errorDetail, added, removed, unchanged, problemCount, valueCount }`.
async fn post_read_now(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    static GUARD: Unserved = READ_NOW;
    let params = HashMap::new();
    let call = match Call::begin(&GUARD, &state, &headers, &params, &body).await {
        Ok(call) => call,
        Err(refused) => return refused,
    };
    let Some(connections) = state.security_connections.as_ref() else {
        return GUARD
            .answer_with_state(&state, &headers, &params, &call.body)
            .await;
    };
    let request_id = request_id_of(&headers);
    let watchlist_id = match call.body_id("securityWatchlistId", "Choose the watchlist to read.") {
        Ok(id) => id,
        Err(error) => return failed(error, request_id),
    };
    let outcome = connections
        .watchlist_reads()
        .read_now(watchlist_id, &call.props)
        .await;
    answer(outcome.map(|outcome| outcome.to_json()), request_id)
}
