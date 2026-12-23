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
use crate::state::{FormFollowUpRecord, FormFollowerRecord, PlatformDomainState};
use crate::{
    assert_authenticated_project_principal, assert_can_write, PlatformError, RequestHeaders,
};
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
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

/// The follow-up of the incident, alert or scheduled maintenance a form's submission created,
/// for somebody who may use it so (`FormFollowUp.getForRecord`, `getRecordForChange`).
pub(super) async fn staff_follow_up_record(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    record_type: &str,
    record_id: &str,
    usage: FollowUpUse,
) -> Result<(FormFollowUpRecord, bool), PlatformError> {
    let auth = authorize_staff_follow_up(state, headers, record_type, record_id, usage).await?;
    let rec = state
        .store
        .get_follow_up(record_type, record_id)
        .await?
        .filter(|record| record.project_id == auth.project_id)
        .ok_or_else(follow_up_record_not_found)?;
    Ok((rec, auth.can_edit))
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

struct StaffSubmissionMeta {
    submission_id: String,
    submitted_at: DateTime<Utc>,
    submitter_name: Option<String>,
    submitter_email: Option<String>,
    title: Option<String>,
    status_page_id: Option<String>,
    followers: Vec<FormFollowerRecord>,
}

async fn load_staff_submission_meta(
    state: &PlatformDomainState,
    rec: &FormFollowUpRecord,
) -> Result<StaffSubmissionMeta, PlatformError> {
    if let Some(detail) = state
        .store
        .list_form_follow_ups(&rec.form_id)
        .await?
        .into_iter()
        .find(|d| {
            d.record.record_id.eq_ignore_ascii_case(&rec.record_id)
                && canonical_follow_up_type(&d.record.record_type)
                    == canonical_follow_up_type(&rec.record_type)
        })
    {
        let mut submitter_name = None;
        let mut title = detail.title.clone();
        let mut status_page_id = detail.status_page_id.clone();
        if let (Some(pool), Some(sub_uuid)) = (state.store.pg_pool(), id_of(&detail.submission_id))
        {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT "submitterName", "title", "statusPageId" FROM "FormSubmission" WHERE "_id" = $1"#,
            )
            .bind(sub_uuid)
            .fetch_optional(pool)
            .await
            {
                submitter_name = row
                    .try_get::<Option<String>, _>("submitterName")
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if title.is_none() {
                    title = row
                        .try_get::<Option<String>, _>("title")
                        .ok()
                        .flatten()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
                if status_page_id.is_none() {
                    status_page_id = row
                        .try_get::<Option<Uuid>, _>("statusPageId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string());
                }
            }
        }
        let submitter_email = (!rec.submitter_email.trim().is_empty())
            .then(|| rec.submitter_email.trim().to_string());
        return Ok(StaffSubmissionMeta {
            submission_id: detail.submission_id,
            submitted_at: detail.created_at,
            submitter_name,
            submitter_email,
            title,
            status_page_id,
            followers: detail.followers,
        });
    }

    let now = state.config.now();
    let followers = rec
        .followers
        .iter()
        .map(|(fid, email)| FormFollowerRecord {
            id: fid.clone(),
            email: email.clone(),
            name: None,
            is_submitter: email.eq_ignore_ascii_case(&rec.submitter_email),
            access_token: None,
            created_at: now,
        })
        .collect();
    let submitter_email =
        (!rec.submitter_email.trim().is_empty()).then(|| rec.submitter_email.trim().to_string());
    Ok(StaffSubmissionMeta {
        submission_id: rec.record_id.clone(),
        submitted_at: now,
        submitter_name: None,
        submitter_email,
        title: None,
        status_page_id: None,
        followers,
    })
}

async fn build_staff_follow_up_record_view(
    state: &PlatformDomainState,
    rec: &FormFollowUpRecord,
    can_edit: bool,
) -> Result<Value, PlatformError> {
    let form = state.store.get_form(&rec.form_id).await?;
    let form_name = form
        .as_ref()
        .map(|f| f.title.trim().to_string())
        .unwrap_or_default();
    let is_follow_up_on = form.as_ref().is_none_or(|f| f.enable_follow_ups);
    let meta = load_staff_submission_meta(state, rec).await?;

    let people: Vec<Value> = meta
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
    view.insert("submissionId".to_string(), json!(meta.submission_id));
    view.insert("formId".to_string(), json!(rec.form_id));
    view.insert("formName".to_string(), json!(form_name));
    view.insert("isFollowUpOn".to_string(), json!(is_follow_up_on));
    view.insert(
        "submittedAt".to_string(),
        json!(meta.submitted_at.to_rfc3339()),
    );
    if let Some(name) = meta.submitter_name {
        view.insert("submitterName".to_string(), json!(name));
    }
    if let Some(email) = meta.submitter_email {
        view.insert("submitterEmail".to_string(), json!(email));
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
    let maybe_rec = state
        .store
        .get_follow_up(&record_type, &record_id)
        .await?
        .filter(|record| record.project_id == auth.project_id);
    let Some(rec) = maybe_rec else {
        if state.store.pg_pool().is_some() {
            return Ok(no_cache_json_response(json!({})));
        }
        return Err(follow_up_record_not_found());
    };
    let view = build_staff_follow_up_record_view(&state, &rec, auth.can_edit).await?;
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
    let (mut rec, _) = staff_follow_up_record(
        &state,
        &headers,
        &record_type,
        &record_id,
        FollowUpUse::Change,
    )
    .await?;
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

    rec.replies.push(json!({
        "id": Uuid::new_v4().to_string(),
        "author": "Team",
        "authorName": author_name,
        "staffUserId": principal.user_id,
        "message": message,
        "files": [],
        "createdAt": state.config.now().to_rfc3339(),
    }));
    state.store.upsert_follow_up(rec.clone()).await?;

    let meta = load_staff_submission_meta(&state, &rec).await?;
    if let Some(ref form) = form {
        let request_title = get_request_title(form, meta.title.as_deref(), &rec.answers);
        let message_html = ou_markdown::render_email_markdown(message);
        for person in &meta.followers {
            let tok = person.access_token.as_deref().unwrap_or("");
            let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
                &state,
                form,
                &meta.submission_id,
                &person.id,
                tok,
                meta.status_page_id.as_deref(),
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

    let view = build_staff_follow_up_record_view(&state, &rec, true).await?;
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
    let (mut rec, _) = staff_follow_up_record(
        &state,
        &headers,
        &record_type,
        &record_id,
        FollowUpUse::Change,
    )
    .await?;
    let form = state.store.get_form(&rec.form_id).await?;
    if form.as_ref().is_some_and(|f| !f.enable_follow_ups) {
        return Err(PlatformError::BadData(
            FORM_FOLLOW_UP_OFF_MESSAGE.to_string(),
        ));
    }
    if rec
        .followers
        .values()
        .any(|existing| existing.eq_ignore_ascii_case(&email))
    {
        return Err(PlatformError::BadData(
            "That person is already following this request.".to_string(),
        ));
    }
    if rec.followers.len() >= FORM_FOLLOW_UP_MAX_PEOPLE {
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

    let follower_id = Uuid::new_v4().to_string();
    let access_token = ou_crypto::generate_password_salt();
    rec.followers.insert(follower_id.clone(), email.clone());
    rec.stopped_emails.remove(&email);

    let persist: Result<(), PlatformError> = async {
        state.store.upsert_follow_up(rec.clone()).await?;
        state
            .store
            .set_follow_up_follower_token(&follower_id, &access_token)
            .await?;
        if let (Some(pool), Some(fid), Some(person_name)) =
            (state.store.pg_pool(), id_of(&follower_id), name.as_deref())
        {
            sqlx::query(
                r#"UPDATE "FormSubmissionFollower"
                   SET "name" = $1, "updatedAt" = NOW()
                   WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(person_name)
            .bind(fid)
            .execute(pool)
            .await
            .map_err(failed)?;
        }
        Ok(())
    }
    .await;
    if let Err(err) = persist {
        state.message_limits.give_back(permit).await;
        return Err(err);
    }

    if let Some(ref form) = form {
        let meta = load_staff_submission_meta(&state, &rec).await?;
        let added_by = lookup_staff_user_name(
            &state,
            principal.user_id.as_deref(),
            principal.user_name.as_deref(),
        )
        .await;
        let request_title = get_request_title(form, meta.title.as_deref(), &rec.answers);
        let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
            &state,
            form,
            &meta.submission_id,
            &follower_id,
            &access_token,
            meta.status_page_id.as_deref(),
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
            &email,
            format!("You were added to a request: {request_title}"),
            "FormFollowUpPersonAdded.hbs",
            vars,
        )
        .await;
    }

    let view = build_staff_follow_up_record_view(&state, &rec, true).await?;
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
    let (mut rec, _) = staff_follow_up_record(
        &state,
        &headers,
        &record_type,
        &record_id,
        FollowUpUse::Change,
    )
    .await?;
    let form = state.store.get_form(&rec.form_id).await?;
    if form.as_ref().is_some_and(|f| !f.enable_follow_ups) {
        return Err(PlatformError::BadData(
            FORM_FOLLOW_UP_OFF_MESSAGE.to_string(),
        ));
    }
    if rec.followers.remove(&follower_id).is_none() {
        return Err(PlatformError::NotFound(
            "That person is not following this request.".to_string(),
        ));
    }
    state.store.upsert_follow_up(rec.clone()).await?;
    let view = build_staff_follow_up_record_view(&state, &rec, true).await?;
    Ok(no_cache_json_response(view))
}
