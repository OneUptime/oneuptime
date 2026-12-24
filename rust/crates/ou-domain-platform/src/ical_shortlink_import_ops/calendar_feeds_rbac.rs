//! Authenticated schedule, project on-call, and scheduled-maintenance calendar feed management
//! routes with table RBAC and `@CanAccessIfCanReadOn` label/owner scoping (`#16353` / `R2-T3-06`).

use super::calendar_feeds::{
    build_feed_status_json, publish_or_enable_feed, rotate_existing_feed, tell_link_turned_on,
};
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::state::{CalendarFeedKind, CallerPrincipal, PlatformDomainState};
use crate::{
    assert_authenticated_project_member, assert_can_write, assert_credentials_present,
    assert_on_plan, assert_table_permission, PlatformError, RequestHeaders,
};
use axum::extract::{Path, State};
use axum::http::header;
use axum::Json;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType, DbError, PgRow, PlanType};
use serde_json::{Map, Value};
use std::sync::Arc;
use uuid::Uuid;

const SCHEDULE_TABLE: &str = "OnCallDutyPolicySchedule";
const SCHEDULE_FEED_TABLE: &str = "OnCallDutyPolicyScheduleCalendarFeed";
const PROJECT_ON_CALL_FEED_TABLE: &str = "ProjectOnCallCalendarFeed";
const MAINTENANCE_FEED_TABLE: &str = "ScheduledMaintenanceCalendarFeed";
const SCHEDULE_FEED_CHANGE_REFUSAL: &str =
    "You do not have permission to change the shared link of this on-call schedule.";
const NO_SCHEDULE_FEED_MESSAGE: &str =
    "This schedule has no shared calendar feed yet. Publish one first.";
const NO_PROJECT_ON_CALL_FEED_MESSAGE: &str =
    "This project has no shared calendar feed yet. Publish one first.";
const NO_MAINTENANCE_FEED_MESSAGE: &str =
    "This project has no calendar link for scheduled maintenance yet. Publish one first.";

/// Refuses a request that does not say it is JSON (`assertJsonRequest`). These routes carry no
/// payload, so this is not about reading one: another site's page can have a browser send a form,
/// plain text or nothing at all with a person's session, but not a JSON content type, and that is
/// what keeps "rotate my link" from being asked for by a page they did not mean to visit. What
/// follows the type, a charset say, does not matter.
fn assert_json_request(headers: &RequestHeaders) -> Result<(), PlatformError> {
    let says_json = headers.get(header::CONTENT_TYPE).is_some_and(|value| {
        String::from_utf8_lossy(value.as_bytes())
            .trim()
            .to_lowercase()
            .starts_with("application/json")
    });
    if says_json {
        return Ok(());
    }
    Err(PlatformError::UnsupportedMediaType(
        "This endpoint expects a JSON request (Content-Type: application/json).".to_string(),
    ))
}

/// What every route that publishes or rotates a calendar link asks before anything else, in
/// Node's order: a credential, the product, a JSON request, and then a member of the project who
/// may write.
pub(super) async fn assert_may_ask_for_link_change(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    product: ProductKey,
) -> Result<(CallerPrincipal, String, String), PlatformError> {
    assert_credentials_present(headers)?;
    state.assert_product_is_on(product).await?;
    assert_json_request(headers)?;
    let caller = assert_authenticated_project_member(headers)?;
    assert_can_write(&caller.0)?;
    Ok(caller)
}

fn validate_schedule_uuid(schedule_id: &str) -> Result<String, PlatformError> {
    let trimmed = schedule_id.trim();
    if Uuid::parse_str(trimmed).is_err() {
        return Err(PlatformError::BadData(
            "A valid on-call schedule ID is required.".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Looks up an existing calendar feed row using the caller's `InteractionProps` so table RBAC
/// and `@CanAccessIfCanReadOn` label/owner scoping are enforced (`findScheduleFeedAsCaller` /
/// `findProjectFeedAsCaller` / `findTeamFeedAsCaller`).
async fn find_feed_row_as_caller(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    table_name: &str,
    project_id: &str,
    schedule_id: Option<&str>,
) -> Result<Option<(String, bool)>, PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(None);
    };
    let props = headers.props()?;
    let table = find_table(table_name).ok_or_else(|| {
        PlatformError::Internal(format!("{table_name} schema descriptor missing."))
    })?;
    let service = dashboard_pg_service(pool, state);
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    if let Some(sid) = schedule_id {
        query.insert(
            "onCallDutyPolicyScheduleId".to_string(),
            Value::String(sid.to_string()),
        );
    }
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("isEnabled".to_string(), Value::Bool(true));
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await
        .map_err(map_db_error)?;
    let Some(row) = found.rows.first() else {
        return Ok(None);
    };
    let Some(id) = row.get("_id").and_then(Value::as_str).map(str::to_string) else {
        return Ok(None);
    };
    let is_enabled = row
        .get("isEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Ok(Some((id, is_enabled)))
}

/// Verifies the target on-call schedule exists in `project_id` and is readable by the caller
/// (enforcing label scoping, owner scoping, and tenant isolation before publishing a feed).
async fn assert_schedule_readable_as_caller(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    project_id: &str,
    schedule_id: &str,
) -> Result<(), PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let props = headers.props()?;
    let table = find_table(SCHEDULE_TABLE).ok_or_else(|| {
        PlatformError::Internal("OnCallDutyPolicySchedule schema descriptor missing.".to_string())
    })?;
    let service = dashboard_pg_service(pool, state);
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(schedule_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await
        .map_err(map_db_error)?;
    if found.rows.is_empty() {
        return Err(PlatformError::NotFound(
            "On-call schedule not found.".to_string(),
        ));
    }
    Ok(())
}

/// Probes non-root `update_one_by` on `table_name` with the caller's `InteractionProps`, enforcing
/// `Update` RBAC, `@CanAccessIfCanReadOn` label scoping, and ownership before rotating/enabling.
async fn probe_feed_update_as_caller(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    table_name: &str,
    feed_id: &str,
    project_id: &str,
    is_enabled: bool,
    refusal_message: &str,
) -> Result<(), PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let props = headers.props()?;
    let table = find_table(table_name).ok_or_else(|| {
        PlatformError::Internal(format!("{table_name} schema descriptor missing."))
    })?;
    let service = dashboard_pg_service(pool, state);
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(feed_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut data = PgRow::new();
    data.insert("isEnabled".to_string(), Value::Bool(is_enabled));
    let changed = service
        .update_one_by(table, query, data, props)
        .await
        .map_err(map_db_error)?;
    if changed == 0 {
        let Ok(feed_uuid) = Uuid::parse_str(feed_id) else {
            return Err(PlatformError::NotFound(
                "Calendar feed not found.".to_string(),
            ));
        };
        let err = service
            .get_unwritten_by_id_error(table, feed_uuid, props, DatabaseRequestType::Update)
            .await;
        return match err {
            DbError::NotFound(_) => Err(PlatformError::NotFound(
                "Calendar feed not found.".to_string(),
            )),
            _ => Err(PlatformError::NotAuthorized(refusal_message.to_string())),
        };
    }
    Ok(())
}

/// Turns the link `feed_id` on as the caller. The audit log is told of one that was off.
async fn turn_link_on_as_caller(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    table_name: &str,
    (feed_id, was_on): (&str, bool),
    project_id: &str,
    refusal_message: &str,
) -> Result<(), PlatformError> {
    probe_feed_update_as_caller(
        state,
        headers,
        table_name,
        feed_id,
        project_id,
        true,
        refusal_message,
    )
    .await?;
    if !was_on {
        let by = headers.props()?;
        tell_link_turned_on(state, table_name, feed_id, project_id, by).await;
    }
    Ok(())
}

/// Probes non-root `check_caller_may_create` on `table_name` with the caller's `InteractionProps`.
async fn probe_feed_create_as_caller(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    table_name: &str,
    project_id: &str,
    schedule_id: Option<&str>,
) -> Result<(), PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let props = headers.props()?;
    let table = find_table(table_name).ok_or_else(|| {
        PlatformError::Internal(format!("{table_name} schema descriptor missing."))
    })?;
    let service = dashboard_pg_service(pool, state);
    let mut data = PgRow::new();
    data.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    if let Some(sid) = schedule_id {
        data.insert(
            "onCallDutyPolicyScheduleId".to_string(),
            Value::String(sid.to_string()),
        );
    }
    service
        .check_caller_may_create(table, data, props)
        .await
        .map_err(map_db_error)
}

pub(super) async fn on_call_schedule_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let schedule_id = validate_schedule_uuid(&schedule_id)?;
    assert_table_permission(
        &principal,
        SCHEDULE_FEED_TABLE,
        DatabaseRequestType::Read,
        "You do not have permission to view this schedule's calendar link.",
    )?;
    if state.store.pg_pool().is_some() {
        let visible = find_feed_row_as_caller(
            &state,
            &headers,
            SCHEDULE_FEED_TABLE,
            &project_id,
            Some(&schedule_id),
        )
        .await?;
        if visible.is_none() {
            return Ok(Json(build_feed_status_json(
                &state,
                None,
                CalendarFeedKind::OnCallSchedule,
            )));
        }
    } else if !principal.reads_every_record_of(SCHEDULE_TABLE) {
        return Ok(Json(build_feed_status_json(
            &state,
            None,
            CalendarFeedKind::OnCallSchedule,
        )));
    }
    let existing = state
        .store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::OnCallSchedule,
            &project_id,
            None,
            Some(&schedule_id),
        )
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::OnCallSchedule,
    )))
}

pub(super) async fn on_call_schedule_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) =
        assert_may_ask_for_link_change(&state, &headers, ProductKey::OnCall).await?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let schedule_id = validate_schedule_uuid(&schedule_id)?;
    if state.store.pg_pool().is_some() {
        if let Some((existing_id, is_enabled)) = find_feed_row_as_caller(
            &state,
            &headers,
            SCHEDULE_FEED_TABLE,
            &project_id,
            Some(&schedule_id),
        )
        .await?
        {
            turn_link_on_as_caller(
                &state,
                &headers,
                SCHEDULE_FEED_TABLE,
                (&existing_id, is_enabled),
                &project_id,
                SCHEDULE_FEED_CHANGE_REFUSAL,
            )
            .await?;
        } else {
            assert_schedule_readable_as_caller(&state, &headers, &project_id, &schedule_id).await?;
            probe_feed_create_as_caller(
                &state,
                &headers,
                SCHEDULE_FEED_TABLE,
                &project_id,
                Some(&schedule_id),
            )
            .await?;
        }
    } else {
        assert_table_permission(
            &principal,
            SCHEDULE_FEED_TABLE,
            DatabaseRequestType::Create,
            "You do not have permission to publish this schedule's calendar link.",
        )?;
    }
    let feed = publish_or_enable_feed(
        &state,
        CalendarFeedKind::OnCallSchedule,
        &project_id,
        Some(&schedule_id),
        &format!("On-Call Schedule {schedule_id}"),
        headers.props()?,
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallSchedule,
    )))
}

pub(super) async fn on_call_schedule_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) =
        assert_may_ask_for_link_change(&state, &headers, ProductKey::OnCall).await?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let schedule_id = validate_schedule_uuid(&schedule_id)?;
    assert_table_permission(
        &principal,
        SCHEDULE_FEED_TABLE,
        DatabaseRequestType::Update,
        SCHEDULE_FEED_CHANGE_REFUSAL,
    )?;
    if state.store.pg_pool().is_some() {
        let Some((existing_id, is_enabled)) = find_feed_row_as_caller(
            &state,
            &headers,
            SCHEDULE_FEED_TABLE,
            &project_id,
            Some(&schedule_id),
        )
        .await?
        else {
            return Err(PlatformError::NotFound(
                NO_SCHEDULE_FEED_MESSAGE.to_string(),
            ));
        };
        probe_feed_update_as_caller(
            &state,
            &headers,
            SCHEDULE_FEED_TABLE,
            &existing_id,
            &project_id,
            is_enabled,
            SCHEDULE_FEED_CHANGE_REFUSAL,
        )
        .await?;
    }
    let feed = rotate_existing_feed(
        &state,
        CalendarFeedKind::OnCallSchedule,
        &project_id,
        Some(&schedule_id),
        NO_SCHEDULE_FEED_MESSAGE,
        headers.props()?,
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallSchedule,
    )))
}

pub(super) async fn on_call_project_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    if !principal.reads_every_record_of(SCHEDULE_TABLE) {
        let mut refused = build_feed_status_json(&state, None, CalendarFeedKind::OnCallProject);
        if let Some(fields) = refused.as_object_mut() {
            fields.insert(
                "refusedReason".to_string(),
                Value::String(
                    "You can see only some of this project's on-call schedules, so its calendar link, which shows every schedule, is not yours to use. Ask a Project Admin for access to every schedule."
                        .to_string(),
                ),
            );
        }
        return Ok(Json(refused));
    }
    assert_table_permission(
        &principal,
        PROJECT_ON_CALL_FEED_TABLE,
        DatabaseRequestType::Read,
        "You do not have permission to view the project on-call calendar feed.",
    )?;
    let existing = state
        .store
        .find_calendar_feed_by_scope(CalendarFeedKind::OnCallProject, &project_id, None, None)
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::OnCallProject,
    )))
}

pub(super) async fn on_call_project_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) =
        assert_may_ask_for_link_change(&state, &headers, ProductKey::OnCall).await?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    if !principal.reads_every_record_of(SCHEDULE_TABLE) {
        return Err(PlatformError::BadData(
            "You can see only some of this project's on-call schedules, so its calendar link is not yours to publish or rotate.".to_string(),
        ));
    }
    if state.store.pg_pool().is_some() {
        if let Some((existing_id, is_enabled)) = find_feed_row_as_caller(
            &state,
            &headers,
            PROJECT_ON_CALL_FEED_TABLE,
            &project_id,
            None,
        )
        .await?
        {
            turn_link_on_as_caller(
                &state,
                &headers,
                PROJECT_ON_CALL_FEED_TABLE,
                (&existing_id, is_enabled),
                &project_id,
                "You do not have permission to change the project on-call calendar feed.",
            )
            .await?;
        } else {
            assert_table_permission(
                &principal,
                PROJECT_ON_CALL_FEED_TABLE,
                DatabaseRequestType::Create,
                "You do not have permission to publish the project on-call calendar feed.",
            )?;
            probe_feed_create_as_caller(
                &state,
                &headers,
                PROJECT_ON_CALL_FEED_TABLE,
                &project_id,
                None,
            )
            .await?;
        }
    } else {
        assert_table_permission(
            &principal,
            PROJECT_ON_CALL_FEED_TABLE,
            DatabaseRequestType::Create,
            "You do not have permission to publish the project on-call calendar feed.",
        )?;
    }
    let feed = publish_or_enable_feed(
        &state,
        CalendarFeedKind::OnCallProject,
        &project_id,
        None,
        "Project On-Call Calendar",
        headers.props()?,
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallProject,
    )))
}

pub(super) async fn on_call_project_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) =
        assert_may_ask_for_link_change(&state, &headers, ProductKey::OnCall).await?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    if !principal.reads_every_record_of(SCHEDULE_TABLE) {
        return Err(PlatformError::BadData(
            "You can see only some of this project's on-call schedules, so its calendar link is not yours to publish or rotate.".to_string(),
        ));
    }
    assert_table_permission(
        &principal,
        PROJECT_ON_CALL_FEED_TABLE,
        DatabaseRequestType::Update,
        "You do not have permission to rotate the project on-call calendar feed.",
    )?;
    if state.store.pg_pool().is_some() {
        let Some((existing_id, is_enabled)) = find_feed_row_as_caller(
            &state,
            &headers,
            PROJECT_ON_CALL_FEED_TABLE,
            &project_id,
            None,
        )
        .await?
        else {
            return Err(PlatformError::NotFound(
                NO_PROJECT_ON_CALL_FEED_MESSAGE.to_string(),
            ));
        };
        probe_feed_update_as_caller(
            &state,
            &headers,
            PROJECT_ON_CALL_FEED_TABLE,
            &existing_id,
            &project_id,
            is_enabled,
            "You do not have permission to rotate the project on-call calendar feed.",
        )
        .await?;
    }
    let feed = rotate_existing_feed(
        &state,
        CalendarFeedKind::OnCallProject,
        &project_id,
        None,
        NO_PROJECT_ON_CALL_FEED_MESSAGE,
        headers.props()?,
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallProject,
    )))
}

pub(super) async fn maintenance_project_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    if !principal.reads_every_record_of("ScheduledMaintenance") {
        let mut refused =
            build_feed_status_json(&state, None, CalendarFeedKind::ScheduledMaintenanceProject);
        if let Some(fields) = refused.as_object_mut() {
            fields.insert("hostWarning".to_string(), Value::Null);
            fields.insert("protocolWarning".to_string(), Value::Null);
            fields.insert("privateHost".to_string(), Value::Null);
            fields.insert(
                "refusedReason".to_string(),
                Value::String(
                    "You can see only some of this project's maintenance events, so its calendar link, which shows every event, is not yours to use. Ask a Project Admin for access to every event."
                        .to_string(),
                ),
            );
        }
        return Ok(Json(refused));
    }
    assert_table_permission(
        &principal,
        MAINTENANCE_FEED_TABLE,
        DatabaseRequestType::Read,
        "You do not have permission to view the scheduled maintenance calendar feed.",
    )?;
    let existing = state
        .store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::ScheduledMaintenanceProject,
            &project_id,
            None,
            None,
        )
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::ScheduledMaintenanceProject,
    )))
}

pub(super) async fn maintenance_project_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) =
        assert_may_ask_for_link_change(&state, &headers, ProductKey::ScheduledMaintenance).await?;
    if !principal.reads_every_record_of("ScheduledMaintenance") {
        return Err(PlatformError::BadData(
            "You must be able to read every scheduled maintenance in the project to manage its calendar link.".to_string(),
        ));
    }
    if state.store.pg_pool().is_some() {
        if let Some((existing_id, is_enabled)) =
            find_feed_row_as_caller(&state, &headers, MAINTENANCE_FEED_TABLE, &project_id, None)
                .await?
        {
            turn_link_on_as_caller(
                &state,
                &headers,
                MAINTENANCE_FEED_TABLE,
                (&existing_id, is_enabled),
                &project_id,
                "You do not have permission to change the scheduled maintenance calendar feed.",
            )
            .await?;
        } else {
            assert_table_permission(
                &principal,
                MAINTENANCE_FEED_TABLE,
                DatabaseRequestType::Create,
                "You do not have permission to publish the scheduled maintenance calendar feed.",
            )?;
            probe_feed_create_as_caller(
                &state,
                &headers,
                MAINTENANCE_FEED_TABLE,
                &project_id,
                None,
            )
            .await?;
        }
    } else {
        assert_table_permission(
            &principal,
            MAINTENANCE_FEED_TABLE,
            DatabaseRequestType::Create,
            "You do not have permission to publish the scheduled maintenance calendar feed.",
        )?;
    }
    let feed = publish_or_enable_feed(
        &state,
        CalendarFeedKind::ScheduledMaintenanceProject,
        &project_id,
        None,
        "Project Scheduled Maintenance",
        headers.props()?,
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::ScheduledMaintenanceProject,
    )))
}

pub(super) async fn maintenance_project_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) =
        assert_may_ask_for_link_change(&state, &headers, ProductKey::ScheduledMaintenance).await?;
    if !principal.reads_every_record_of("ScheduledMaintenance") {
        return Err(PlatformError::BadData(
            "You must be able to read every scheduled maintenance in the project to manage its calendar link.".to_string(),
        ));
    }
    assert_table_permission(
        &principal,
        MAINTENANCE_FEED_TABLE,
        DatabaseRequestType::Update,
        "You do not have permission to rotate the scheduled maintenance calendar feed.",
    )?;
    if state.store.pg_pool().is_some() {
        let Some((existing_id, is_enabled)) =
            find_feed_row_as_caller(&state, &headers, MAINTENANCE_FEED_TABLE, &project_id, None)
                .await?
        else {
            return Err(PlatformError::NotFound(
                NO_MAINTENANCE_FEED_MESSAGE.to_string(),
            ));
        };
        probe_feed_update_as_caller(
            &state,
            &headers,
            MAINTENANCE_FEED_TABLE,
            &existing_id,
            &project_id,
            is_enabled,
            "You do not have permission to rotate the scheduled maintenance calendar feed.",
        )
        .await?;
    }
    let feed = rotate_existing_feed(
        &state,
        CalendarFeedKind::ScheduledMaintenanceProject,
        &project_id,
        None,
        NO_MAINTENANCE_FEED_MESSAGE,
        headers.props()?,
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::ScheduledMaintenanceProject,
    )))
}
