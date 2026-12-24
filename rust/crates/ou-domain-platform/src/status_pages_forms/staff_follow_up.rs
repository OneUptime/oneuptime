//! Staff `FormFollowUpRecordAPI` handlers (`GET /form-follow-up/:recordType/:recordId`,
//! `/reply`, `/people`, `/people/:followerId/remove`) returning Node's exact
//! `FormFollowUpRecordView`, writing private internal notes through caller `PgService`,
//! and emailing active followers (`#16566`).

use super::form_submit_and_follow_up::{
    format_follow_up_reply_note, internal_note_spec, normalize_follow_up_file_entry,
    platform_error_from_message_limit, send_form_follow_up_email, FORM_FOLLOW_UP_NAME_MAX_LENGTH,
    FORM_FOLLOW_UP_OFF_MESSAGE,
};
use super::*;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::pg_forms_security::{canonical_follow_up_type, follow_up_target_table_and_column};
use crate::pg_store::{failed, id_of};
use crate::public_form::{pg_create_target_internal_note, TargetInternalNoteInput};
use crate::state::{FormFollowUpDetail, PlatformDomainState};
use crate::{
    assert_authenticated_project_principal, assert_can_write, PlatformError, RequestHeaders,
};
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType};
use ou_domain_core::message_limits::MessageKind;
use ou_security::sanitize_key_segment;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

pub(super) fn follow_up_record_not_found() -> PlatformError {
    PlatformError::NotFound("Follow-up record not found.".to_string())
}

/// What a caller does with the follow-up of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FollowUpUse {
    /// Reads who sent the request, who follows it and what they wrote.
    Read,
    /// Replies, or changes who follows it.
    Change,
}

struct StaffFollowUpAuth {
    project_id: String,
    can_edit: bool,
}

async fn authorize_staff_follow_up(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    record_type: &str,
    record_id: &str,
    usage: FollowUpUse,
) -> Result<StaffFollowUpAuth, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(headers)?;
    let (record_table, notes_column) =
        follow_up_target_table_and_column(&canonical_follow_up_type(record_type))
            .ok_or_else(follow_up_record_not_found)?;
    let notes_table = format!("{record_table}InternalNote");
    let may_not_edit = || PlatformError::NotAuthorized(MAY_NOT_EDIT_FOLLOWED_RECORD.to_string());
    let can_edit = if let Some(pool) = state.store.pg_pool() {
        let (Some(id), Some(record_model), Some(notes_model)) = (
            id_of(record_id),
            find_table(record_table),
            find_table(&notes_table),
        ) else {
            return Err(follow_up_record_not_found());
        };
        let props = headers.props()?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
        let only_id = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        service
            .find_one_by_id(record_model, id, Some(&only_id), props)
            .await
            .map_err(map_db_error)?
            .ok_or_else(follow_up_record_not_found)?;
        if usage == FollowUpUse::Read {
            let of_record = Map::from_iter([(notes_column.to_string(), json!(id.to_string()))]);
            service
                .find_by(
                    notes_model,
                    of_record,
                    Some(&only_id),
                    None,
                    0,
                    1,
                    props,
                    false,
                )
                .await
                .map_err(map_db_error)?;
        }
        let may_edit = principal.user_id.is_some()
            && !principal.is_read_only
            && service
                .find_one_updatable_by_id(record_model, id, &only_id, props)
                .await
                .is_ok_and(|found| found.is_some());
        if usage == FollowUpUse::Change && !may_edit {
            return Err(may_not_edit());
        }
        may_edit
    } else {
        if !principal.may(record_table, DatabaseRequestType::Read) {
            return Err(follow_up_record_not_found());
        }
        let may_edit = principal.user_id.is_some()
            && !principal.is_read_only
            && principal.may(record_table, DatabaseRequestType::Update);
        if usage == FollowUpUse::Change && !may_edit {
            return Err(may_not_edit());
        }
        may_edit
    };
    Ok(StaffFollowUpAuth {
        project_id,
        can_edit,
    })
}

/// The submission that created a record, with who follows it and what was written, as it is
/// stored now.
async fn stored_follow_up(
    state: &PlatformDomainState,
    record_type: &str,
    record_id: &str,
) -> Result<Option<FormFollowUpDetail>, PlatformError> {
    let Some(record) = state.store.get_follow_up(record_type, record_id).await? else {
        return Ok(None);
    };
    state
        .store
        .find_form_follow_up_by_id(&record.form_id, &record.record_id)
        .await
}

/// The same after a change made to it, for the page that asked for the change
/// (`FormFollowUp.getChangedRecordView`).
async fn changed_follow_up(
    state: &PlatformDomainState,
    record_type: &str,
    record_id: &str,
) -> Result<FormFollowUpDetail, PlatformError> {
    stored_follow_up(state, record_type, record_id)
        .await?
        .ok_or_else(follow_up_record_not_found)
}

/// The follow-up of the incident, alert or scheduled maintenance a form's submission created,
/// for somebody who may change it (`FormFollowUp.getRecordForChange`).
async fn staff_follow_up_for_change(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    record_type: &str,
    record_id: &str,
) -> Result<FormFollowUpDetail, PlatformError> {
    let auth =
        authorize_staff_follow_up(state, headers, record_type, record_id, FollowUpUse::Change)
            .await?;
    stored_follow_up(state, record_type, record_id)
        .await?
        .filter(|detail| detail.record.project_id == auth.project_id)
        .ok_or_else(follow_up_record_not_found)
}

fn no_cache_json_response(value: Value) -> Response {
    let mut response = (StatusCode::OK, Json(value)).into_response();
    let hdrs = response.headers_mut();
    hdrs.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    hdrs.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    hdrs.insert(header::EXPIRES, HeaderValue::from_static("0"));
    response
}

async fn lookup_staff_user_name(
    state: &PlatformDomainState,
    user_id: Option<&str>,
    fallback_name: Option<&str>,
) -> String {
    if let (Some(pool), Some(uid)) = (state.store.pg_pool(), user_id.and_then(id_of)) {
        if let Ok(Some(row)) = sqlx::query(
            r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(uid)
        .fetch_optional(pool)
        .await
        {
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let email = row
                .try_get::<Option<String>, _>("email")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(found) = name.or(email) {
                return found;
            }
        }
    }
    fallback_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("The team")
        .to_string()
}

/// The name whoever sent the request gave, if any.
async fn submitter_name(
    state: &PlatformDomainState,
    submission_id: &str,
) -> Result<Option<String>, PlatformError> {
    let (Some(pool), Some(id)) = (state.store.pg_pool(), id_of(submission_id)) else {
        return Ok(None);
    };
    let name: Option<Option<String>> =
        sqlx::query_scalar(r#"SELECT "submitterName" FROM "FormSubmission" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(failed)?;
    Ok(name
        .flatten()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty()))
}

async fn build_staff_follow_up_record_view(
    state: &PlatformDomainState,
    detail: &FormFollowUpDetail,
    can_edit: bool,
) -> Result<Value, PlatformError> {
    let rec = &detail.record;
    let form = state.store.get_form(&rec.form_id).await?;
    let form_name = form
        .as_ref()
        .map(|f| f.title.trim().to_string())
        .unwrap_or_default();
    let is_follow_up_on = form.as_ref().is_none_or(|f| f.enable_follow_ups);

    let people: Vec<Value> = detail
        .followers
        .iter()
        .map(|person| {
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(person.id));
            if let Some(name) = person
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("name".to_string(), json!(name));
            }
            obj.insert("email".to_string(), json!(person.email));
            obj.insert("isSubmitter".to_string(), json!(person.is_submitter));
            obj.insert("addedAt".to_string(), json!(person.created_at.to_rfc3339()));
            Value::Object(obj)
        })
        .collect();

    let messages: Vec<Value> = rec
        .replies
        .iter()
        .map(|reply| {
            let id = reply
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let created_at = reply
                .get("createdAt")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| state.config.now().to_rfc3339());
            let author = match reply.get("author").and_then(Value::as_str) {
                Some("Team") => "Team",
                Some("Requester") => "Requester",
                _ => {
                    if reply.get("staffUserId").is_some_and(|v| !v.is_null()) {
                        "Team"
                    } else {
                        "Requester"
                    }
                }
            };
            let author_name = reply
                .get("authorName")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let text = reply
                .get("text")
                .or_else(|| reply.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let files: Vec<Value> = reply
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(normalize_follow_up_file_entry)
                        .collect()
                })
                .unwrap_or_default();
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(id));
            obj.insert("createdAt".to_string(), json!(created_at));
            obj.insert("author".to_string(), json!(author));
            obj.insert("authorName".to_string(), json!(author_name));
            if let Some(email) = reply
                .get("authorEmail")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("authorEmail".to_string(), json!(email));
            }
            obj.insert("text".to_string(), json!(text));
            obj.insert("files".to_string(), Value::Array(files));
            Value::Object(obj)
        })
        .collect();

    let mut view = Map::new();
    view.insert("submissionId".to_string(), json!(detail.submission_id));
    view.insert("formId".to_string(), json!(rec.form_id));
    view.insert("formName".to_string(), json!(form_name));
    view.insert("isFollowUpOn".to_string(), json!(is_follow_up_on));
    view.insert(
        "submittedAt".to_string(),
        json!(detail.created_at.to_rfc3339()),
    );
    if let Some(name) = submitter_name(state, &detail.submission_id).await? {
        view.insert("submitterName".to_string(), json!(name));
    }
    let submitter_email = rec.submitter_email.trim();
    if !submitter_email.is_empty() {
        view.insert("submitterEmail".to_string(), json!(submitter_email));
    }
    view.insert("people".to_string(), Value::Array(people));
    view.insert("messages".to_string(), Value::Array(messages));
    view.insert("canReply".to_string(), json!(can_edit && is_follow_up_on));
    view.insert("maxPeople".to_string(), json!(FORM_FOLLOW_UP_MAX_PEOPLE));
    Ok(Value::Object(view))
}

pub(super) async fn staff_follow_up_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    let auth = authorize_staff_follow_up(
        &state,
        &headers,
        &record_type,
        &record_id,
        FollowUpUse::Read,
    )
    .await?;
    let stored = stored_follow_up(&state, &record_type, &record_id)
        .await?
        .filter(|detail| detail.record.project_id == auth.project_id);
    let Some(detail) = stored else {
        if state.store.pg_pool().is_some() {
            return Ok(no_cache_json_response(json!({})));
        }
        return Err(follow_up_record_not_found());
    };
    let view = build_staff_follow_up_record_view(&state, &detail, auth.can_edit).await?;
    Ok(no_cache_json_response(view))
}

/// `ProductsOfRequest.formFollowUpRecord`: Forms, plus the product of the
/// record type in the path (`Incident`, `Alert`, or `ScheduledMaintenance`).
pub(super) fn form_follow_up_record_products(record_type: &str) -> Vec<ProductKey> {
    let mut products = vec![ProductKey::Forms];
    match record_type.trim() {
        "Incident" | "incident" => products.push(ProductKey::Incidents),
        "Alert" | "alert" => products.push(ProductKey::Alerts),
        "ScheduledMaintenance" | "scheduled-maintenance" | "scheduled_maintenance" => {
            products.push(ProductKey::ScheduledMaintenance);
        }
        _ => {}
    }
    products
}

pub(super) async fn staff_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let (principal, _) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_products_on(&form_follow_up_record_products(&record_type))
        .await?;
    assert_can_write(&principal)?;
    let message = body
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("message is required.".to_string()))?;
    if message.chars().count() > FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH {
        return Err(PlatformError::BadData(format!(
            "Message must be at most {FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH} characters."
        )));
    }
    let detail = staff_follow_up_for_change(&state, &headers, &record_type, &record_id).await?;
    let rec = &detail.record;
    let form = state.store.get_form(&rec.form_id).await?;
    if form.as_ref().is_some_and(|f| !f.enable_follow_ups) {
        return Err(PlatformError::BadData(
            FORM_FOLLOW_UP_OFF_MESSAGE.to_string(),
        ));
    }

    if let (Some(pool), Some(project_uuid), Some(target_uuid), Some((nt, fk, jt, jfk))) = (
        state.store.pg_pool(),
        id_of(&rec.project_id),
        id_of(&rec.record_id),
        internal_note_spec(&rec.record_type),
    ) {
        let note_service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        let note_body = format_follow_up_reply_note(message);
        pg_create_target_internal_note(
            pool,
            Some(note_service.as_ref()),
            TargetInternalNoteInput {
                table_name: nt,
                fk_column: fk,
                join_table: jt,
                join_fk_column: jfk,
                project_uuid,
                target_uuid,
                note_body: &note_body,
                attachment_file_ids: &[],
                props: headers.props()?.clone(),
            },
        )
        .await?;
    }

    let author_name = lookup_staff_user_name(
        &state,
        principal.user_id.as_deref(),
        principal.user_name.as_deref(),
    )
    .await;

    let reply = json!({
        "id": Uuid::new_v4().to_string(),
        "author": "Team",
        "authorName": author_name,
        "staffUserId": principal.user_id,
        "message": message,
        "files": [],
        "createdAt": state.config.now().to_rfc3339(),
    });
    state.store.add_follow_up_message(&detail, &reply).await?;

    // Writing the note may have taken a while: who follows the request now is told, and the page
    // shows what others wrote meanwhile.
    let detail = changed_follow_up(&state, &record_type, &record_id).await?;
    if let Some(ref form) = form {
        let request_title =
            get_request_title(form, detail.title.as_deref(), &detail.record.answers);
        let message_html = ou_markdown::render_email_markdown(message);
        for person in &detail.followers {
            let tok = person.access_token.as_deref().unwrap_or("");
            let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
                &state,
                form,
                &detail.submission_id,
                &person.id,
                tok,
                detail.status_page_id.as_deref(),
            )
            .await;
            if tok.is_empty() && !is_sign_in_required {
                continue;
            }
            let mut vars = Map::new();
            vars.insert("formName".to_string(), json!(form.title.trim()));
            vars.insert("requestTitle".to_string(), json!(request_title));
            vars.insert("authorName".to_string(), json!(author_name));
            vars.insert("message".to_string(), json!(message_html));
            vars.insert("fileNames".to_string(), json!(""));
            vars.insert("requestUrl".to_string(), json!(request_url));
            vars.insert(
                "isSignInRequired".to_string(),
                json!(if is_sign_in_required { "true" } else { "" }),
            );
            send_form_follow_up_email(
                &state,
                &form.project_id,
                &person.email,
                format!("New message on your request: {request_title}"),
                "FormFollowUpMessage.hbs",
                vars,
            )
            .await;
        }
    }

    let view = build_staff_follow_up_record_view(&state, &detail, true).await?;
    Ok(no_cache_json_response(view))
}

pub(super) async fn staff_follow_up_add_person(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    let (principal, _) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_products_on(&form_follow_up_record_products(&record_type))
        .await?;
    assert_can_write(&principal)?;
    let email = parse_follow_up_email(body.get("email").and_then(Value::as_str))
        .ok_or_else(|| PlatformError::BadData("Valid email is required.".to_string()))?;
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if name
        .as_deref()
        .is_some_and(|n| n.chars().count() > FORM_FOLLOW_UP_NAME_MAX_LENGTH)
    {
        return Err(PlatformError::BadData(format!(
            "A name cannot be more than {FORM_FOLLOW_UP_NAME_MAX_LENGTH} characters."
        )));
    }
    let detail = staff_follow_up_for_change(&state, &headers, &record_type, &record_id).await?;
    let form = state.store.get_form(&detail.record.form_id).await?;
    if form.as_ref().is_some_and(|f| !f.enable_follow_ups) {
        return Err(PlatformError::BadData(
            FORM_FOLLOW_UP_OFF_MESSAGE.to_string(),
        ));
    }
    if detail
        .followers
        .iter()
        .any(|person| person.email.eq_ignore_ascii_case(&email))
    {
        return Err(PlatformError::BadData(
            "That person is already following this request.".to_string(),
        ));
    }
    if detail.followers.len() >= FORM_FOLLOW_UP_MAX_PEOPLE {
        return Err(PlatformError::BadData(format!(
            "A request can have at most {FORM_FOLLOW_UP_MAX_PEOPLE} people following it."
        )));
    }

    let client = headers
        .client_ip()
        .map(|ip| sanitize_key_segment(ip, false))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let permit = state
        .message_limits
        .assert_may_send(&client, MessageKind::FormFollowUpInvite, &email)
        .await
        .map_err(platform_error_from_message_limit)?;

    let added = new_follower(&state, email, name);
    if let Err(err) = state.store.add_follow_up_follower(&detail, &added).await {
        state.message_limits.give_back(permit).await;
        return Err(err);
    }

    if let Some(ref form) = form {
        let added_by = lookup_staff_user_name(
            &state,
            principal.user_id.as_deref(),
            principal.user_name.as_deref(),
        )
        .await;
        let request_title =
            get_request_title(form, detail.title.as_deref(), &detail.record.answers);
        let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
            &state,
            form,
            &detail.submission_id,
            &added.id,
            added.access_token.as_deref().unwrap_or_default(),
            detail.status_page_id.as_deref(),
        )
        .await;
        let mut vars = Map::new();
        vars.insert("formName".to_string(), json!(form.title.trim()));
        vars.insert("requestTitle".to_string(), json!(request_title));
        vars.insert("addedBy".to_string(), json!(added_by));
        vars.insert("requestUrl".to_string(), json!(request_url));
        vars.insert(
            "isSignInRequired".to_string(),
            json!(if is_sign_in_required { "true" } else { "" }),
        );
        send_form_follow_up_email(
            &state,
            &form.project_id,
            &added.email,
            format!("You were added to a request: {request_title}"),
            "FormFollowUpPersonAdded.hbs",
            vars,
        )
        .await;
    }

    let detail = changed_follow_up(&state, &record_type, &record_id).await?;
    let view = build_staff_follow_up_record_view(&state, &detail, true).await?;
    Ok(no_cache_json_response(view))
}

pub(super) async fn staff_follow_up_remove_person(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id, follower_id)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let (principal, _) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_products_on(&form_follow_up_record_products(&record_type))
        .await?;
    assert_can_write(&principal)?;
    let detail = staff_follow_up_for_change(&state, &headers, &record_type, &record_id).await?;
    let form = state.store.get_form(&detail.record.form_id).await?;
    if form.as_ref().is_some_and(|f| !f.enable_follow_ups) {
        return Err(PlatformError::BadData(
            FORM_FOLLOW_UP_OFF_MESSAGE.to_string(),
        ));
    }
    let follower = detail
        .followers
        .iter()
        .find(|person| person.id.eq_ignore_ascii_case(&follower_id))
        .ok_or_else(|| {
            PlatformError::NotFound("That person is not following this request.".to_string())
        })?;
    state
        .store
        .remove_follow_up_follower(&detail, follower)
        .await?;
    let detail = changed_follow_up(&state, &record_type, &record_id).await?;
    let view = build_staff_follow_up_record_view(&state, &detail, true).await?;
    Ok(no_cache_json_response(view))
}
