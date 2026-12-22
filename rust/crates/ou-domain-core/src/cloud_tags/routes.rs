//! `CloudRequiredTagAPI`'s read (`POST /cloud-required-tag/coverage`, `{ cloudAccountId? }`):
//! how much of the accounts' spend and resources carry their required tags, the trend of both,
//! and the resources that lack one, the costliest first ([`super::coverage::read`]). Read as
//! the caller: only the accounts they may read are counted, and only the resources they may
//! read are named.

use super::coverage::{read, CoverageError, COVERAGE_ROUTE};
use crate::{assert_credentials_present, parse_json_object, DomainError};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use chrono::Utc;
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_notifications::node_url::refused_value;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a request that names no project is told.
pub const NAMES_NO_PROJECT: &str =
    "This request names no project. Send the project's ID in the tenantid header.";

/// What the coverage route reads with.
#[derive(Clone)]
pub struct CoverageRoutesState {
    /// Who asks.
    pub auth: Arc<dyn AuthResolver>,
    /// The records, read as OneUptime.
    pub pool: PgPool,
    /// The records, read as the caller may read them.
    pub service: Arc<PgService>,
    /// The costs.
    pub clickhouse: Option<ClickHouseClient>,
}

impl std::fmt::Debug for CoverageRoutesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoverageRoutesState")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

/// The coverage route, under `/api` as the server mounts it.
pub fn routes(state: Arc<CoverageRoutesState>) -> Router {
    Router::new()
        .route(COVERAGE_ROUTE, post(coverage))
        .with_state(state)
}

/// `ObjectID.validateUUID`: `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`.
fn account_id_of(body: &serde_json::Map<String, Value>) -> Result<Option<Uuid>, DomainError> {
    let Some(Value::String(raw)) = body.get("cloudAccountId") else {
        return Ok(None);
    };
    let id = ou_model_hooks::js::trim(raw);
    if id.is_empty() {
        return Ok(None);
    }
    let parts: Vec<&str> = id.split('-').collect();
    let is_uuid = parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, length)| {
            part.len() == length && part.chars().all(|c| c.is_ascii_hexdigit())
        });
    match Uuid::parse_str(id) {
        Ok(account) if is_uuid => Ok(Some(account)),
        _ => Err(DomainError::BadData(format!(
            "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
            refused_value(id)
        ))),
    }
}

fn refusal(error: CoverageError) -> DomainError {
    match error {
        CoverageError::Refused(refused) => DomainError::from(refused),
        other => {
            tracing::error!("Cloud tag coverage could not be read: {other}");
            DomainError::Internal(other.to_string())
        }
    }
}

async fn coverage(
    State(state): State<Arc<CoverageRoutesState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: query,
        headers,
        body: Some(payload.clone()),
    };
    let props = authenticate_request(state.auth.as_ref(), &input).await?;
    let project_id = props
        .normalized_tenant_id()
        .and_then(|tenant| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DomainError::BadData(NAMES_NO_PROJECT.to_string()))?;
    // Every read below is as the caller: no one reads nothing.
    assert_credentials_present(&props)?;
    let cloud_account_id = account_id_of(&payload)?;
    let coverage = read(
        &state.pool,
        state.clickhouse.as_ref(),
        &state.service,
        project_id,
        cloud_account_id,
        &props,
        Utc::now(),
    )
    .await
    .map_err(refusal)?;
    Ok(Json(serde_json::to_value(coverage).map_err(|error| {
        DomainError::Internal(error.to_string())
    })?))
}
