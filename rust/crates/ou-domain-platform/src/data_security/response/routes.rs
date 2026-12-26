//! HTTP routes for Data Security store response actions and issue containment:
//!
//! - `POST /data-store/{id}/response-actions` (`DS_READ_BY_KEY`)
//! - `POST /data-store/{id}/respond` (`DS_OPERATE`)
//! - `POST /data-security-issue/{id}/containment` (`DS_READ_ISSUES`)

use super::actions::{invalid_action_message, ResponseAction};
use super::containment::read_issue_containment;
use super::service::{get_availability, run, RunResponseInput};
use super::ResponseOutcome;
use crate::data_security::ai::proposal_actions::Press;
use crate::security_data::{DS_OPERATE, DS_READ_BY_KEY, DS_READ_ISSUES};
use crate::served_route::{route, Call};
use crate::state::PlatformDomainState;
use axum::routing::post;
use axum::Router;
use ou_config::EnvSource;
use ou_database_agent::js::is_js_uuid;
use ou_db_pg::{find_table, DbError};
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

async fn read_store_for_caller(call: &Call, store_id: Uuid) -> Result<(), DbError> {
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))?;
    let mut query = serde_json::Map::new();
    query.insert("_id".to_string(), json!(store_id.to_string()));
    query.insert("projectId".to_string(), json!(call.project_id.to_string()));
    let mut select = serde_json::Map::new();
    select.insert("_id".to_string(), json!(true));
    let found = call
        .service
        .find_by(table, query, Some(&select), None, 0, 1, &call.props, false)
        .await?;
    if found.rows.is_empty() {
        return Err(DbError::BadData("Data store not found.".to_string()));
    }
    Ok(())
}

async fn assert_updatable_store_for_caller(
    press: &Press<'_>,
    store_id: Uuid,
) -> Result<(), DbError> {
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))?;
    let mut select = serde_json::Map::new();
    select.insert("_id".to_string(), json!(true));
    select.insert("projectId".to_string(), json!(true));
    let found = press
        .service
        .find_one_updatable_by_id(table, store_id, &select, press.props)
        .await?;
    let is_of_project = found
        .as_ref()
        .and_then(|row| row.get("projectId"))
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        == Some(press.project_id);
    if !is_of_project {
        return Err(DbError::BadData("Data store not found.".to_string()));
    }
    Ok(())
}

async fn read_issue_of_store(
    press: &Press<'_>,
    store_id: Uuid,
    raw: Option<&Value>,
) -> Result<Option<Uuid>, DbError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData("Issue not found.".to_string()));
    };
    if s.is_empty() {
        return Ok(None);
    }
    if !is_js_uuid(s) {
        return Err(DbError::BadData("Issue not found.".to_string()));
    }
    let issue_id =
        Uuid::parse_str(s).map_err(|_| DbError::BadData("Issue not found.".to_string()))?;
    let table = find_table("DataSecurityIssue")
        .ok_or_else(|| DbError::Database("DataSecurityIssue is not in the schema.".to_string()))?;
    let mut query = serde_json::Map::new();
    query.insert("_id".to_string(), json!(issue_id.to_string()));
    query.insert("projectId".to_string(), json!(press.project_id.to_string()));
    query.insert("dataStoreId".to_string(), json!(store_id.to_string()));
    let mut select = serde_json::Map::new();
    select.insert("_id".to_string(), json!(true));
    let found = press
        .service
        .find_by(table, query, Some(&select), None, 0, 1, press.props, false)
        .await?;
    if found.rows.is_empty() {
        return Err(DbError::BadData("Issue not found.".to_string()));
    }
    Ok(Some(issue_id))
}

/// What a press of a response button asks for, as it was sent.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RespondAsk<'a> {
    /// The store.
    pub(crate) data_store_id: Uuid,
    /// The response action, by its name.
    pub(crate) action: Option<&'a str>,
    /// The issue it is run from, if any.
    pub(crate) data_security_issue_id: Option<&'a Value>,
}

/// Runs one response action on a store as the person who pressed, who may change it
/// (`DataSecurityButtons.respond`): what Fix it from here does, and Ask AI's action.
pub(crate) async fn respond(
    press: &Press<'_>,
    ask: RespondAsk<'_>,
) -> Result<ResponseOutcome, DbError> {
    assert_updatable_store_for_caller(press, ask.data_store_id).await?;
    let action = ask
        .action
        .and_then(ResponseAction::parse)
        .ok_or_else(|| DbError::BadData(invalid_action_message()))?;
    let issue_id =
        read_issue_of_store(press, ask.data_store_id, ask.data_security_issue_id).await?;
    let default_clouds;
    let clouds: &Clouds = match press.clouds {
        Some(clouds) => clouds,
        None => {
            default_clouds =
                Clouds::new(Arc::new(EnvSource::from_process_env().unwrap_or_default()))
                    .map_err(DbError::Database)?;
            &default_clouds
        }
    };
    run(RunResponseInput {
        pool: press.pool,
        service: press.service,
        clouds,
        encryption_secret: press.secrets.0,
        previous_encryption_secret: press.secrets.1,
        project_id: press.project_id,
        data_store_id: ask.data_store_id,
        action,
        user_id: press.props.user_id.as_deref(),
        data_security_issue_id: issue_id,
        now: press.now,
    })
    .await
}

route!(
    /// `POST /data-store/{id}/response-actions`: which response actions the store can take now.
    read_response_actions,
    DS_READ_BY_KEY,
    |call| {
        let store_id = call.path_id("Not found.")?;
        read_store_for_caller(&call, store_id).await?;
        let availability = get_availability(&call.pool, call.project_id, store_id).await?;
        serde_json::to_value(&availability).map_err(|e| DbError::Database(e.to_string()))
    }
);

route!(
    /// `POST /data-store/{id}/respond`: runs one Data Security response action on the store.
    respond_on_store,
    DS_OPERATE,
    |call| {
        let store_id = call.path_id("Not found.")?;
        let outcome = respond(
            &call.press(),
            RespondAsk {
                data_store_id: store_id,
                action: call.body.get("action").and_then(Value::as_str),
                data_security_issue_id: call.body.get("dataSecurityIssueId"),
            },
        )
        .await?;
        serde_json::to_value(&outcome).map_err(|e| DbError::Database(e.to_string()))
    }
);

route!(
    /// `POST /data-security-issue/{id}/containment`: scrub rules hiding a telemetry issue at ingest.
    read_issue_containment_route,
    DS_READ_ISSUES,
    |call| {
        let issue_id = call.path_id("Not found.")?;
        let containment = read_issue_containment(
            &call.pool,
            &call.service,
            call.clickhouse.as_ref(),
            call.project_id,
            issue_id,
            &call.props,
            call.now,
        )
        .await?;
        Ok(json!({ "containment": containment }))
    }
);

/// Mounts the response & containment routes under `/api`.
pub fn router() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(
            "/data-store/{id}/response-actions",
            post(read_response_actions),
        )
        .route("/data-store/{id}/respond", post(respond_on_store))
        .route(
            "/data-security-issue/{id}/containment",
            post(read_issue_containment_route),
        )
}
