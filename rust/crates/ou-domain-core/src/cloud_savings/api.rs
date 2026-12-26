//! The savings routes behind the Dashboard's buttons (Node's `CloudSavingsAPI`):
//!
//! ```text
//! POST /cloud-savings/offer                   what Apply would do
//! POST /cloud-savings/apply                   ask for it (made at once by an approver)
//! POST /cloud-savings/action/:id/approve      an owner's approval
//! POST /cloud-savings/action/:id/dismiss      a no, with a reason
//! POST /cloud-savings/action/:id/undo         take it back
//! POST /cloud-savings/fix-in-code             a pull request instead, a task in Code
//! POST /cloud-savings/summary                 saved this month, and what waits
//! POST /cloud-savings/schedule/:id/preview    what a schedule picks now
//! ```
//!
//! A route lets in whoever may read the project's savings, or ask for one, for a saving or a
//! schedule that they read themselves; who may approve, dismiss or undo a change - an owner of
//! its resource - is decided from the change itself ([`super::actions`]). Every route that
//! changes something is refused while the server has Cloud switched off, and the pull request
//! while Code is.

use super::actions::{self, Ask, SAVING_NOT_FOUND};
use super::code_fix;
use super::runner::Engine;
use super::summary::{self, SCHEDULE_NOT_FOUND};
use crate::network_inventory::{assert_caller_may_read_row, enriched_props, pg_service_for};
use crate::shown_image_access::build_pg_service;
use crate::state::CoreDomainState;
use crate::{
    assert_authenticated_project_member, assert_credential_can_write, assert_credentials_present,
    assert_permitted_in_project, assert_tenant_scoped, authenticate, parse_json_object,
    DomainError,
};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::post,
    Json, Router,
};
use chrono::{DateTime, Utc};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::table_permission::{ModelPermissions, CLOUD_COST_RECOMMENDATION, CLOUD_RESOURCE};
use ou_db_pg::{DatabaseRequestType, InteractionProps};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Why a person who may not read or ask for savings is refused.
pub const ROUTE_REFUSED_MESSAGE: &str =
    "You do not have permission to act on this project's cloud savings.";

/// Why a route is refused on a server that reaches no database of its own (one built for
/// tests): it has nothing to read the savings from.
const NO_DATABASE: &str =
    "This OneUptime server reaches no database of its own, so it cannot act on cloud savings.";

/// What a route lets in, and what it refuses while a product is switched off.
#[derive(Debug, Clone, Copy)]
struct Gate {
    /// The records it is about, and what whoever it lets in may do with them.
    asks: (ModelPermissions, DatabaseRequestType),
    /// It changes a customer's cloud (or a change of one): refused while Cloud is off.
    changes: bool,
    /// It starts a task in Code: refused while Code is off.
    starts_code_work: bool,
}

/// A read: the dialog's offer, the strip, a schedule's preview. Who may read the savings
/// the page lists.
const READS: Gate = Gate {
    asks: (CLOUD_COST_RECOMMENDATION, DatabaseRequestType::Read),
    changes: false,
    starts_code_work: false,
};
/// Approve, dismiss, undo: who may read the project's cloud resources, decided by the
/// change's owners.
const ACTS: Gate = Gate {
    asks: (CLOUD_RESOURCE, DatabaseRequestType::Read),
    changes: true,
    starts_code_work: false,
};
/// Apply: who may edit the project's cloud resources.
const REQUESTS: Gate = Gate {
    asks: (CLOUD_RESOURCE, DatabaseRequestType::Update),
    changes: true,
    starts_code_work: false,
};
/// The pull request: as apply, and while Code is on.
const STARTS_CODE_WORK: Gate = Gate {
    asks: (CLOUD_RESOURCE, DatabaseRequestType::Update),
    changes: true,
    starts_code_work: true,
};

/// Mounts the savings routes.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route("/cloud-savings/offer", post(offer))
        .route("/cloud-savings/apply", post(apply))
        .route("/cloud-savings/action/{actionId}/approve", post(approve))
        .route("/cloud-savings/action/{actionId}/dismiss", post(dismiss))
        .route("/cloud-savings/action/{actionId}/undo", post(undo))
        .route("/cloud-savings/fix-in-code", post(fix_in_code))
        .route("/cloud-savings/summary", post(summary_route))
        .route(
            "/cloud-savings/schedule/{scheduleId}/preview",
            post(schedule_preview),
        )
}

/// An id from a body or a path, or why not (`readCloudSavingsId`): a UUID, written out
/// with its dashes.
fn read_id(value: Option<&Value>, what: &str) -> Result<Uuid, DomainError> {
    let refused = || DomainError::BadData(format!("Name the {what} as its id."));
    let text = value.and_then(Value::as_str).ok_or_else(refused)?;
    let is_dashed = text.len() == 36
        && text.bytes().enumerate().all(|(at, byte)| {
            if matches!(at, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        });
    if !is_dashed {
        return Err(refused());
    }
    Uuid::parse_str(text).map_err(|_| refused())
}

/// Refused while `product` is switched off on this server (`refuseWhileOff`): what an
/// admin saved, else `SERVER_PRODUCTS`, as every route of a product reads it.
async fn refuse_while_off(
    state: &CoreDomainState,
    pool: &PgPool,
    product: ProductKey,
) -> Result<(), DomainError> {
    let products = ServerProducts::new(
        Arc::new(build_pg_service(
            pool,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
            state.config.billing_enabled,
        )),
        &state.server_products_env,
        state.disable_telemetry_ingestion,
    );
    Ok(products.assert_product_is_on(product).await?)
}

/// A request let in: who sends it, about which project, and its body.
struct Entered {
    props: InteractionProps,
    project: String,
    project_id: Uuid,
    body: Map<String, Value>,
    pool: PgPool,
    now: DateTime<Utc>,
}

impl Entered {
    fn ask<'a>(&'a self, state: &'a CoreDomainState) -> Ask<'a> {
        Ask {
            pool: &self.pool,
            props: &self.props,
            project: &self.project,
            project_id: self.project_id,
            billing_enabled: state.config.billing_enabled,
            now: self.now,
            code_tasks: state.cloud_savings_code_tasks.as_deref(),
        }
    }

    /// The saving the body names, which whoever asks reads: one that the page lists for them.
    async fn read_saving(&self, state: &CoreDomainState) -> Result<Uuid, DomainError> {
        let saving = read_id(self.body.get("cloudCostRecommendationId"), "saving")?;
        assert_caller_may_read_row(
            state,
            "CloudCostRecommendation",
            &saving.to_string(),
            &self.project,
            &self.props,
            SAVING_NOT_FOUND,
        )
        .await?;
        Ok(saving)
    }
}

/// Lets a request in as Node's route does: someone signed in, the products it needs on,
/// a person of the project, who may do what the route asks.
async fn enter(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
    gate: Gate,
) -> Result<Entered, DomainError> {
    let payload = parse_json_object(body)?;
    let props = authenticate(state, headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    let pool = state
        .store
        .pg_pool()
        .cloned()
        .ok_or_else(|| DomainError::ServiceUnavailable(NO_DATABASE.to_string()))?;
    if gate.changes {
        refuse_while_off(state, &pool, ProductKey::Cloud).await?;
    }
    if gate.starts_code_work {
        refuse_while_off(state, &pool, ProductKey::Code).await?;
    }
    let project = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project)?;
    if gate.changes {
        assert_credential_can_write(&props)?;
    }
    let (model, op) = gate.asks;
    assert_permitted_in_project(&props, &project, &model.names(op), ROUTE_REFUSED_MESSAGE)?;
    let project_id = Uuid::parse_str(&project)
        .map_err(|_| DomainError::BadData(crate::PROJECT_ID_REQUIRED_MESSAGE.to_string()))?;
    let now = DateTime::<Utc>::from_timestamp_millis(
        i64::try_from(state.clock.now_ms()).unwrap_or(i64::MAX),
    )
    .unwrap_or_else(Utc::now);
    Ok(Entered {
        props,
        project,
        project_id,
        body: payload,
        pool,
        now,
    })
}

/// What takes a change's steps: refused, before anything is written, on a server that
/// reaches no cloud. It tells the owners what a person's undo could not start again, as the
/// step job does.
fn engine_of(state: &CoreDomainState, pool: &PgPool) -> Result<Engine, DomainError> {
    let clouds = state.clouds.clone().ok_or_else(|| {
        DomainError::ServiceUnavailable(
            "This OneUptime server reaches no cloud, so it cannot change a cloud resource."
                .to_string(),
        )
    })?;
    Ok(Engine::new(
        pool.clone(),
        clouds,
        state.config.encryption_secret.clone(),
        state.config.previous_encryption_secret.clone(),
        state.savings_mail.clone(),
    ))
}

async fn offer(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let entered = enter(&state, &headers, qp, &body, READS).await?;
    let saving = entered.read_saving(&state).await?;
    Ok(Json(actions::offer(entered.ask(&state), saving).await?))
}

async fn apply(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let entered = enter(&state, &headers, qp, &body, REQUESTS).await?;
    let saving = entered.read_saving(&state).await?;
    // Only an unticked box (false) leaves the final snapshot out.
    let final_snapshot = entered.body.get("finalSnapshot") != Some(&Value::Bool(false));
    let engine = engine_of(&state, &entered.pool)?;
    Ok(Json(
        actions::apply(entered.ask(&state), &engine, saving, final_snapshot).await?,
    ))
}

async fn approve(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(action_id): Path<String>,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let entered = enter(&state, &headers, qp, &body, ACTS).await?;
    let action = read_id(Some(&Value::String(action_id)), "change")?;
    let engine = engine_of(&state, &entered.pool)?;
    Ok(Json(
        actions::approve(entered.ask(&state), &engine, action).await?,
    ))
}

async fn dismiss(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(action_id): Path<String>,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let entered = enter(&state, &headers, qp, &body, ACTS).await?;
    let action = read_id(Some(&Value::String(action_id)), "change")?;
    Ok(Json(
        actions::dismiss(entered.ask(&state), action, entered.body.get("reason")).await?,
    ))
}

async fn undo(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(action_id): Path<String>,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let entered = enter(&state, &headers, qp, &body, ACTS).await?;
    let action = read_id(Some(&Value::String(action_id)), "change")?;
    let engine = engine_of(&state, &entered.pool)?;
    Ok(Json(
        actions::undo(entered.ask(&state), &engine, action).await?,
    ))
}

async fn fix_in_code(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let entered = enter(&state, &headers, qp, &body, STARTS_CODE_WORK).await?;
    let saving = entered.read_saving(&state).await?;
    Ok(Json(
        code_fix::fix_in_code(
            entered.ask(&state),
            saving,
            entered.body.get("codeRepositoryId"),
        )
        .await?,
    ))
}

async fn summary_route(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let entered = enter(&state, &headers, qp, &body, READS).await?;
    Ok(Json(
        summary::read(
            &entered.pool,
            &entered.props,
            &entered.project,
            entered.project_id,
            entered.now,
        )
        .await?,
    ))
}

async fn schedule_preview(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(schedule_id): Path<String>,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let entered = enter(&state, &headers, qp, &body, READS).await?;
    let schedule = read_id(Some(&Value::String(schedule_id)), "schedule")?;
    let (pool, project) = (&entered.pool, &entered.project);
    assert_caller_may_read_row(
        &state,
        "CloudOffHoursSchedule",
        &schedule.to_string(),
        project,
        &entered.props,
        SCHEDULE_NOT_FOUND,
    )
    .await?;
    let service = pg_service_for(&state, pool);
    let reader = enriched_props(pool, &entered.props, project).await?;
    Ok(Json(
        summary::preview(
            pool,
            (&service, &reader),
            entered.project_id,
            schedule,
            entered.now,
        )
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_id_is_a_dashed_uuid_and_nothing_else() {
        let id = "0F8FAD5B-D9CB-469F-A165-70867728950E";
        assert!(read_id(Some(&json!(id)), "saving").is_ok());
        for refused in [
            json!("0f8fad5bd9cb469fa16570867728950e"),
            json!("{0f8fad5b-d9cb-469f-a165-70867728950e}"),
            json!(" 0f8fad5b-d9cb-469f-a165-70867728950e"),
            json!(12),
            Value::Null,
        ] {
            let answer = read_id(Some(&refused), "saving");
            assert!(
                matches!(
                    &answer,
                    Err(DomainError::BadData(message)) if message == "Name the saving as its id."
                ),
                "{refused}: {answer:?}"
            );
        }
        assert!(read_id(None, "change").is_err());
    }
}
