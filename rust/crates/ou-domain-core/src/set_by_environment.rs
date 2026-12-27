//! Which records of two lists in the Admin Dashboard the environment sets in part, by id, each
//! with the columns it sets: the lists mark them, and offer no change of those columns, which
//! would be refused ([`SetRecords`]). For a master admin:
//!
//! - `GET /llm-provider/set-by-environment`: the global LLM provider of `GLOBAL_LLM_PROVIDER_*`.
//! - `GET /probe/set-by-environment`: the global probes that register themselves.

use crate::state::CoreDomainState;
use crate::{assert_master_admin, authenticate, DomainError};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use ou_model_hooks::set_by_environment::{SetColumns, SetRecords};
use std::collections::HashMap;
use std::sync::Arc;

/// The routes, merged under `/api`.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route("/llm-provider/set-by-environment", get(llm_provider))
        .route("/probe/set-by-environment", get(global_probes))
}

async fn llm_provider(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<SetColumns>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), query, None).await?;
    assert_master_admin(&props)?;
    Ok(Json(SetRecords::llm_provider().into_columns()))
}

async fn global_probes(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<SetColumns>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), query, None).await?;
    assert_master_admin(&props)?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(Json(SetColumns::new()));
    };
    Ok(Json(SetRecords::global_probes(pool).await?.into_columns()))
}
