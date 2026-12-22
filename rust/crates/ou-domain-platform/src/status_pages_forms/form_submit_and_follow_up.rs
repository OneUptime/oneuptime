use super::*;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::pg_forms_security::{canonical_follow_up_type, follow_up_target_table_and_column};
use crate::pg_store::{failed, id_of, SYSTEM_ACTOR};
use crate::public_form::{
    build_public_form, create_form_target_and_submission, get_form_questions_for_template,
    pg_load_form_build_inputs, read_form_fields, resolve_hidden_template_answers,
    sort_form_answers, validate_form_submission, CreatedFormSubmission, FormTargetType,
    SortedFormAnswers, FORM_SUBMISSION_BODY_MESSAGE,
};
use crate::state::{
    FormFollowUpDetail, FormFollowUpRecord, FormFollowerRecord, FormRecord, FormSecuritySettings,
    PlatformDomainState,
};
use crate::{
    assert_authenticated_project_principal, assert_can_write, PlatformError, RequestHeaders,
};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method};
use axum::Json;
use ou_crypto::encrypt;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, AuditEvent, DatabaseRequestType, WorkflowTriggerEvent};
use ou_domain_core::message_limits::MessageKind;
use ou_domain_core::MessageLimitError;
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::{is_forbidden_hostname, is_private_hostname, SsrfPolicy};
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_security::{sanitize_key_segment, RateLimitDecision};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

pub(super) async fn send_form_follow_up_email(
    state: &PlatformDomainState,
    project_id: &str,
    to_email: &str,
    subject: String,
    template_type: &'static str,
    vars: Map<String, Value>,
) {
    let Some(ref mail) = state.mail_service else {
        return;
    };
    let email = OutgoingEmail {
        to_email: to_email.to_string(),
        envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some(template_type.to_string()),
            vars,
            body: None,
            language: None,
        },
        project_log_subject: None,
        cc_emails: Vec::new(),
        reply_to_email: None,
        attachments: Vec::new(),
    };
    let options = EmailSendOptions {
        project_id: Some(project_id.to_string()),
        ..EmailSendOptions::default()
    };
    if let Err(err) = mail.send(&email, &options).await {
        tracing::warn!(
            error = %err,
            template = template_type,
            to = to_email,
            "Form follow-up email could not be delivered"
        );
    }
}

/// Best-effort SSRF-safe POST to `Form.targetSettings.webhookUrl` after submission creation.
pub(super) async fn dispatch_form_submission_webhook(webhook_url: &str, payload: &Value) {
    let trimmed = webhook_url.trim();
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return;
    }
    let Some(host) = parsed.host_str() else {
        return;
    };
    let unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if is_forbidden_hostname(unbracketed) || is_private_hostname(unbracketed) {
        return;
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let ips: Vec<std::net::IpAddr> = if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>() {
        vec![ip]
    } else {
        match tokio::net::lookup_host((unbracketed, port)).await {
            Ok(iter) => iter.map(|addr| addr.ip()).collect(),
            Err(_) => return,
        }
    };
    let policy = SsrfPolicy::default();
    if ips.is_empty() || policy.validate_url_and_ips(trimmed, &ips).is_err() {
        return;
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let retry = RetryConfig {
        max_attempts: 1,
        request_timeout: std::time::Duration::from_secs(10),
        ..RetryConfig::default()
    };
    if let Err(err) = send_pinned_request(
        &policy,
        &retry,
        Method::POST,
        trimmed,
        ips,
        headers,
        Some(Bytes::from(payload.to_string())),
    )
    .await
    {
        tracing::warn!(error = %err, "Form post-submission webhook failed");
    }
}

async fn emit_structured_form_submission_effects(
    state: &PlatformDomainState,
    form: &FormRecord,
    created: &CreatedFormSubmission,
    sorted: &SortedFormAnswers,
    answers: &Map<String, Value>,
) {
    if let Some(ref audit) = state.audit_emitter {
        audit
            .emit_audit(AuditEvent {
                table_name: "FormSubmission".to_string(),
                operation: "Create".to_string(),
                record_id: created.submission_id.clone(),
                tenant_id: Some(form.project_id.clone()),
                user_id: None,
                actor_type: "System".to_string(),
                actor_id: None,
                api_key_name: None,
                mcp_client_name: None,
                workflow_name: None,
            })
            .await;
    }
    if let Some(ref wf) = state.workflow_emitter {
        let mut wf_data = Map::new();
        wf_data.insert("_id".to_string(), json!(created.submission_id));
        wf_data.insert("formId".to_string(), json!(form.id));
        wf_data.insert(
            "targetType".to_string(),
            json!(FormTargetType::from_stored(&form.target_type).as_str()),
        );
        wf_data.insert("createdRecordId".to_string(), json!(created.record_id));
        if let Some(ref reference) = created.reference {
            wf_data.insert("reference".to_string(), json!(reference));
        }
        wf_data.insert("title".to_string(), json!(created.title));
        wf.emit_workflow(WorkflowTriggerEvent {
            table_name: "FormSubmission".to_string(),
            trigger: "on-create".to_string(),
            record_id: created.submission_id.clone(),
            tenant_id: Some(form.project_id.clone()),
            data: wf_data,
            is_part_of_create: true,
            heard_only_where_watched: false,
            updated_custom_fields: None,
        })
        .await;
    }
    if let Some(webhook_url) = form
        .target_settings
        .as_ref()
        .and_then(|s| s.get("webhookUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let webhook_payload = json!({
            "formId": form.id,
            "formName": form.title,
            "targetType": FormTargetType::from_stored(&form.target_type).as_str(),
            "submissionId": created.submission_id,
            "createdRecordId": created.record_id,
            "reference": created.reference.as_deref().unwrap_or(""),
            "title": created.title,
            "submitterName": sorted.submitter_name.as_deref().unwrap_or(""),
            "submitterEmail": sorted.submitter_email.as_deref().unwrap_or(""),
            "answers": answers,
        });
        dispatch_form_submission_webhook(webhook_url, &webhook_payload).await;
    }
}

struct StructuredFormFollowUpInput<'a> {
    settings: FormSecuritySettings,
    verified_email: Option<&'a str>,
    created: &'a CreatedFormSubmission,
    sorted: &'a SortedFormAnswers,
    answers: Map<String, Value>,
}

async fn create_structured_form_follow_up(
    state: &PlatformDomainState,
    form: &FormRecord,
    input: StructuredFormFollowUpInput<'_>,
) -> Result<Option<Value>, PlatformError> {
    let StructuredFormFollowUpInput {
        settings,
        verified_email,
        created,
        sorted,
        answers,
    } = input;
    let follow_up_email = if form.require_sign_in {
        verified_email.map(str::to_string)
    } else {
        verified_email
            .map(str::to_string)
            .or_else(|| parse_follow_up_email(sorted.submitter_email.as_deref()))
    };

    if !(settings.enable_follow_ups && form.enable_follow_ups) {
        return Ok(None);
    }
    let Some(email) = follow_up_email else {
        return Ok(None);
    };

    let follower_id = Uuid::new_v4();
    let access_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    if let (Some(pool), Some(project_uuid), Some(form_uuid), Some(sub_uuid)) = (
        state.store.pg_pool(),
        id_of(&form.project_id),
        id_of(&form.id),
        id_of(&created.submission_id),
    ) {
        let encrypted_token = encrypt(&access_token, &state.config.encryption_secret);
        let follower_name = sorted
            .submitter_name
            .as_deref()
            .map(|s| s.chars().take(100).collect::<String>());
        sqlx::query(
            r#"INSERT INTO "FormSubmissionFollower" (
                   "_id", "projectId", "formId", "formSubmissionId",
                   "email", "name", "isSubmitter", "accessToken",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, $6, TRUE, $7, 1, $8, NOW(), NOW())"#,
        )
        .bind(follower_id)
        .bind(project_uuid)
        .bind(form_uuid)
        .bind(sub_uuid)
        .bind(&email)
        .bind(follower_name)
        .bind(encrypted_token)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    } else {
        let mut followers = BTreeMap::new();
        followers.insert(follower_id.to_string(), email.clone());
        let follow_up = FormFollowUpRecord {
            record_id: created.record_id.clone(),
            record_type: FormTargetType::from_stored(&form.target_type)
                .as_str()
                .to_string(),
            form_id: form.id.clone(),
            project_id: form.project_id.clone(),
            submitter_email: email.clone(),
            answers: Value::Object(answers),
            replies: Vec::new(),
            followers,
            stopped_emails: HashSet::new(),
        };
        state.store.upsert_follow_up(follow_up).await?;
        state
            .store
            .set_follow_up_follower_token(&follower_id.to_string(), &access_token)
            .await?;
    }

    // Email the submitter their follow-up link (`FormFollowUpStarted.hbs`).
    let request_title = match created.reference.as_deref() {
        Some(r) if !r.is_empty() && !created.title.is_empty() => {
            format!("{r}: {}", created.title)
        }
        Some(r) if !r.is_empty() => r.to_string(),
        _ => created.title.clone(),
    };
    let request_url = build_form_follow_up_url(
        &state.config,
        form,
        &created.submission_id,
        &follower_id.to_string(),
        &access_token,
    );
    let mut vars = Map::new();
    vars.insert("formName".to_string(), json!(form.title));
    vars.insert("requestTitle".to_string(), json!(request_title));
    vars.insert("requestUrl".to_string(), json!(request_url));
    vars.insert(
        "isSignInRequired".to_string(),
        json!(if form.require_sign_in { "true" } else { "" }),
    );
    send_form_follow_up_email(
        state,
        &form.project_id,
        &email,
        format!("Your request: {request_title}"),
        "FormFollowUpStarted.hbs",
        vars,
    )
    .await;

    let follow_up_json = if form.require_sign_in || verified_email.is_some() {
        json!({
            "submissionId": created.submission_id,
            "emailedTo": email,
        })
    } else {
        json!({
            "credential": format_follow_up_credential(
                &follower_id.to_string(),
                &access_token,
            ),
            "emailedTo": email,
        })
    };
    Ok(Some(follow_up_json))
}

async fn verify_form_captcha(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    captcha_token: Option<&str>,
) -> Result<(), PlatformError> {
    if state.config.captcha.is_enabled() {
        state
            .config
            .captcha
            .verify(captcha_token, headers.client_ip())
            .await
            .map_err(|err| PlatformError::BadData(err.to_string()))?;
    }
    Ok(())
}

/// Per-form hourly ceiling (`FormRateLimit.reserveFormSubmission`), checked
/// only after every validation passes so invalid requests never consume the
/// form's shared submission allowance.
async fn reserve_per_form_hourly_submission(
    state: &PlatformDomainState,
    form: &FormRecord,
) -> Result<(), PlatformError> {
    match state
        .form_rate_limit
        .reserve_form_submission(Some(&form.share_key))
        .await
    {
        RateLimitDecision::Allowed => Ok(()),
        RateLimitDecision::RateLimited {
            retry_after_seconds,
            ..
        } => Err(PlatformError::TooManyRequests {
            message: "This form has reached its submission limit for now. Please try again later."
                .to_string(),
            retry_after_secs: retry_after_seconds.max(1),
        }),
        RateLimitDecision::CounterUnavailable => Err(PlatformError::ServiceUnavailable {
            message: "Submissions cannot be accepted right now. Please try again in a few minutes."
                .to_string(),
            retry_after_secs: None,
        }),
    }
}

fn default_legacy_record_type(target_type: &str) -> &'static str {
    match target_type.trim().to_ascii_lowercase().as_str() {
        "alert" => "alert",
        "scheduledmaintenance" | "scheduled-maintenance" => "scheduled-maintenance",
        _ => "incident",
    }
}

struct StructuredFormSubmissionInput<'a> {
    headers: &'a RequestHeaders,
    payload: &'a Value,
    captcha_token: Option<&'a str>,
    settings: FormSecuritySettings,
    verified_email: Option<&'a str>,
    status_page_id: Option<&'a str>,
}

async fn submit_structured_form(
    state: &PlatformDomainState,
    form: &FormRecord,
    input: StructuredFormSubmissionInput<'_>,
) -> Result<Json<Value>, PlatformError> {
    let StructuredFormSubmissionInput {
        headers,
        payload,
        captcha_token,
        settings,
        verified_email,
        status_page_id,
    } = input;
    let Some(data_val) = payload.get("data").filter(|v| v.is_object()) else {
        return Err(PlatformError::BadData(
            FORM_SUBMISSION_BODY_MESSAGE.to_string(),
        ));
    };

    verify_form_captcha(state, headers, captcha_token).await?;

    let inputs = pg_load_form_build_inputs(state.store.pg_pool(), form).await?;
    let built = build_public_form(form, &inputs, state.config.captcha.is_enabled());
    let template_id = data_val
        .get("templateId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let matched_template =
        template_id.and_then(|id| built.stored_templates.iter().find(|t| t.id == id));
    let questions =
        get_form_questions_for_template(&built, matched_template.map(|t| t.id.as_str()));

    let mut answers =
        validate_form_submission(&questions.asked, data_val).map_err(PlatformError::BadData)?;
    let hidden_answers = resolve_hidden_template_answers(
        &built,
        matched_template.map(|t| t.id.as_str()),
        &questions.answered_by_template,
    );
    for (k, v) in hidden_answers {
        answers.entry(k).or_insert(v);
    }

    let sorted = sort_form_answers(&built, &answers);

    reserve_per_form_hourly_submission(state, form).await?;

    let created = create_form_target_and_submission(
        state.store.pg_pool(),
        form,
        &built,
        &answers,
        &sorted,
        matched_template.map(|t| t.name.as_str()),
        status_page_id,
    )
    .await?;

    emit_structured_form_submission_effects(state, form, &created, &sorted, &answers).await;
    let follow_up_json = create_structured_form_follow_up(
        state,
        form,
        StructuredFormFollowUpInput {
            settings,
            verified_email,
            created: &created,
            sorted: &sorted,
            answers,
        },
    )
    .await?;

    let mut resp = Map::new();
    if let Some(reference) = created.reference {
        resp.insert("reference".to_string(), Value::String(reference));
    }
    if let Some(msg) = form
        .success_message
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        resp.insert("successMessage".to_string(), Value::String(msg.to_string()));
    }
    if let Some(fu) = follow_up_json {
        resp.insert("followUp".to_string(), fu);
    }
    Ok(Json(Value::Object(resp)))
}

pub(super) async fn submit_form_core(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &RequestHeaders,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<Json<Value>, PlatformError> {
    let status_page_id = page.status_page_id();
    let settings = state.store.get_form_security_settings(&form.id).await?;
    let visitor = signed_in_form_visitor(state, form, headers, settings, page).await?;
    if form.require_sign_in && visitor.is_none() {
        return Err(PlatformError::NotAuthenticated(
            FORM_SIGN_IN_REQUIRED_MESSAGE.to_string(),
        ));
    }

    if !payload.is_object() {
        return Err(PlatformError::BadData(
            FORM_SUBMISSION_BODY_MESSAGE.to_string(),
        ));
    }
    let captcha_token: Option<&str> = match payload.get("captchaToken") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if s.len() > FORM_CAPTCHA_TOKEN_MAX_LENGTH {
                return Err(PlatformError::BadData(
                    "The verification token is too long.".to_string(),
                ));
            }
            Some(s.as_str())
        }
        Some(_) => {
            return Err(PlatformError::BadData(
                "The verification token must be text.".to_string(),
            ));
        }
    };

    let verified_email = parse_follow_up_email(visitor.as_deref());

    let structured_fields = read_form_fields(&form.fields);
    let has_data_envelope = payload.get("data").is_some();

    if has_data_envelope || !structured_fields.is_empty() {
        return submit_structured_form(
            state,
            form,
            StructuredFormSubmissionInput {
                headers,
                payload,
                captcha_token,
                settings,
                verified_email: verified_email.as_deref(),
                status_page_id,
            },
        )
        .await;
    }

    let answers = payload
        .get("data")
        .or_else(|| payload.get("answers"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !answers.is_object() {
        return Err(PlatformError::BadData(
            "The submission must be a JSON object with the form's answers.".to_string(),
        ));
    }

    // Enforce CAPTCHA and per-form hourly ceiling unconditionally on empty-fields
    // submissions too, before persisting any row.
    verify_form_captcha(state, headers, captcha_token).await?;

    // On a form requiring sign-in, the submitter's email comes ONLY from the
    // verified form session — never from client-supplied fields or headers.
    let body_email = parse_follow_up_email(
        payload
            .get("submitterEmail")
            .and_then(Value::as_str)
            .or_else(|| answers.get("submitterEmail").and_then(Value::as_str)),
    );
    let follow_up_email = if form.require_sign_in {
        verified_email.clone()
    } else {
        verified_email.clone().or_else(|| body_email.clone())
    };
    let stored_email = follow_up_email.clone().unwrap_or_default();

    let record_type = match payload.get("recordType") {
        None | Some(Value::Null) => default_legacy_record_type(&form.target_type).to_string(),
        Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
            "incident" => "incident".to_string(),
            "alert" => "alert".to_string(),
            "scheduled-maintenance" => "scheduled-maintenance".to_string(),
            _ => {
                return Err(PlatformError::BadData(
                    FORM_SUBMISSION_BODY_MESSAGE.to_string(),
                ));
            }
        },
        Some(_) => {
            return Err(PlatformError::BadData(
                FORM_SUBMISSION_BODY_MESSAGE.to_string(),
            ));
        }
    };

    reserve_per_form_hourly_submission(state, form).await?;

    let record_id = Uuid::new_v4().to_string();

    let mut followers = BTreeMap::new();
    let mut minted_follower: Option<(String, String, String)> = None;
    if settings.enable_follow_ups {
        if let Some(email) = follow_up_email {
            let follower_id = Uuid::new_v4().to_string();
            let access_token = ou_crypto::generate_password_salt();
            followers.insert(follower_id.clone(), email.clone());
            minted_follower = Some((follower_id, access_token, email));
        }
    }

    let follow_up = FormFollowUpRecord {
        record_id: record_id.clone(),
        record_type: record_type.clone(),
        form_id: form.id.clone(),
        project_id: form.project_id.clone(),
        submitter_email: stored_email,
        answers,
        replies: Vec::new(),
        followers,
        stopped_emails: HashSet::new(),
    };
    state.store.upsert_follow_up(follow_up).await?;

    let follow_up_json = if let Some((follower_id, access_token, email)) = minted_follower {
        state
            .store
            .set_follow_up_follower_token(&follower_id, &access_token)
            .await?;
        if form.require_sign_in || verified_email.is_some() {
            Some(json!({
                "submissionId": record_id,
                "emailedTo": email,
            }))
        } else {
            Some(json!({
                "credential": format_follow_up_credential(&follower_id, &access_token),
                "emailedTo": email,
            }))
        }
    } else {
        None
    };

    let mut response = json!({
        "submitted": true,
        "formId": form.id,
        "submissionId": record_id,
        "recordType": record_type,
        "recordId": record_id,
    });
    if let (Some(map), Some(fu)) = (response.as_object_mut(), follow_up_json) {
        map.insert("followUp".to_string(), fu);
    }
    Ok(Json(response))
}

/// Node's one answer for a follow-up request a visitor may not open
/// (`FORM_FOLLOW_UP_NOT_AVAILABLE_MESSAGE`): it does not tell which requests
/// exist.
pub(super) const FORM_FOLLOW_UP_NOT_AVAILABLE: &str = "This request is not available. The link may be out of date, or you may no longer be following it.";

/// `FORM_FOLLOW_UP_BODY_MESSAGE`.
pub(super) const FORM_FOLLOW_UP_BODY_MESSAGE: &str =
    "The request must be a JSON object that says which request it is about.";

pub(super) struct FollowUpAccess {
    pub(super) credential: Option<String>,
    pub(super) submission_id: Option<String>,
}

pub(super) struct VerifiedFollowUpReader {
    pub(super) detail: FormFollowUpDetail,
    pub(super) follower: Option<FormFollowerRecord>,
    pub(super) signed_in_as: Option<String>,
    pub(super) is_following: bool,
}

pub(super) fn read_follow_up_access(payload: &Value) -> Result<FollowUpAccess, PlatformError> {
    let Some(access) = payload.get("access").and_then(Value::as_object) else {
        return Err(PlatformError::BadData(
            FORM_FOLLOW_UP_BODY_MESSAGE.to_string(),
        ));
    };
    let read_opt = |key: &str| {
        access
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| s.len() <= 200)
            .map(ToString::to_string)
    };
    Ok(FollowUpAccess {
        credential: read_opt("credential"),
        submission_id: read_opt("submissionId"),
    })
}

/// Resolves and authenticates the public follow-up reader (`FormFollowUp.findReader`):
/// - When `form.require_sign_in` is true, requires a verified live form private-user
///   session (a link credential alone is never enough) and checks that the signed-in
///   email follows the submission (or `allow_signed_in_visitors_to_see_all_requests`).
/// - Otherwise, verifies the `<followerId>-<64_hex_token>` credential in constant time
///   against the stored `FormSubmissionFollower.accessToken` scoped to this form.
pub(super) async fn find_follow_up_reader(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<VerifiedFollowUpReader, PlatformError> {
    let access = read_follow_up_access(payload)?;
    let settings = state.store.get_form_security_settings(&form.id).await?;
    if !settings.enable_follow_ups {
        return Err(PlatformError::NotFound(
            FORM_FOLLOW_UP_NOT_AVAILABLE.to_string(),
        ));
    }

    if form.require_sign_in {
        let visitor = signed_in_form_visitor(state, form, headers, settings, page)
            .await?
            .ok_or_else(|| {
                PlatformError::NotAuthenticated(FORM_SIGN_IN_REQUIRED_MESSAGE.to_string())
            })?;

        // Resolve submission by `submissionId`, or by credential's follower ID
        // (matching Node's `getSubmissionIdOfAccess`).
        let detail = if let Some(sub_id) = access
            .submission_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            state
                .store
                .find_form_follow_up_by_id(&form.id, sub_id)
                .await?
        } else if let Some((fid, _)) = access
            .credential
            .as_deref()
            .and_then(parse_follow_up_credential)
        {
            state
                .store
                .find_form_follow_up_by_follower(&form.id, &fid)
                .await?
                .map(|(detail, _)| detail)
        } else {
            None
        };

        let Some(detail) = detail else {
            return Err(PlatformError::NotFound(
                FORM_FOLLOW_UP_NOT_AVAILABLE.to_string(),
            ));
        };

        let matched_follower = detail
            .followers
            .iter()
            .find(|f| f.email.eq_ignore_ascii_case(&visitor))
            .cloned();

        if let Some(follower) = matched_follower {
            return Ok(VerifiedFollowUpReader {
                detail,
                follower: Some(follower),
                signed_in_as: Some(visitor),
                is_following: true,
            });
        }
        if settings.allow_signed_in_visitors_to_see_all_requests {
            return Ok(VerifiedFollowUpReader {
                detail,
                follower: None,
                signed_in_as: Some(visitor),
                is_following: false,
            });
        }
        return Err(PlatformError::NotFound(
            FORM_FOLLOW_UP_NOT_AVAILABLE.to_string(),
        ));
    }

    // Anonymous / link-credential form: parse `<followerId>-<64_hex_token>` and
    // verify in constant time against the persisted active follower's token.
    let parsed = access
        .credential
        .as_deref()
        .and_then(parse_follow_up_credential);
    let found = match parsed.as_ref() {
        Some((fid, _)) => {
            state
                .store
                .find_form_follow_up_by_follower(&form.id, fid)
                .await?
        }
        None => None,
    };
    let stored_token = found
        .as_ref()
        .and_then(|(_, follower)| follower.access_token.as_deref());
    let presented_token = parsed.as_ref().map(|(_, token)| token.as_str());
    let is_own_link = follow_up_token_matches(stored_token, presented_token);

    let Some((detail, follower)) = found.filter(|_| is_own_link) else {
        return Err(PlatformError::NotFound(
            FORM_FOLLOW_UP_NOT_AVAILABLE.to_string(),
        ));
    };

    Ok(VerifiedFollowUpReader {
        detail,
        follower: Some(follower),
        signed_in_as: None,
        is_following: true,
    })
}

pub(super) fn build_public_follow_up_view(
    form: &FormRecord,
    reader: &VerifiedFollowUpReader,
) -> Value {
    let people: Vec<Value> = reader
        .detail
        .followers
        .iter()
        .map(|person| {
            let mut obj = serde_json::Map::new();
            obj.insert("id".to_string(), Value::String(person.id.clone()));
            if let Some(name) = &person.name {
                obj.insert("name".to_string(), Value::String(name.clone()));
            }
            obj.insert("email".to_string(), Value::String(person.email.clone()));
            obj.insert("isSubmitter".to_string(), Value::Bool(person.is_submitter));
            obj.insert(
                "addedAt".to_string(),
                Value::String(person.created_at.to_rfc3339()),
            );
            Value::Object(obj)
        })
        .collect();
    json!({
        "submissionId": reader.detail.submission_id,
        "recordId": reader.detail.record.record_id,
        "recordType": reader.detail.record.record_type,
        "formId": form.id,
        "formName": form.title,
        "submittedAt": reader.detail.created_at.to_rfc3339(),
        "answers": reader.detail.record.answers,
        "isFollowing": reader.is_following,
        "people": people,
        "messages": reader.detail.record.replies,
        "maxPeople": FORM_FOLLOW_UP_MAX_PEOPLE,
    })
}

pub(super) async fn handle_public_follow_up_get(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<Json<Value>, PlatformError> {
    let reader = find_follow_up_reader(state, form, headers, payload, page).await?;
    Ok(Json(build_public_follow_up_view(form, &reader)))
}

pub(super) async fn handle_public_follow_up_reply(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<Json<Value>, PlatformError> {
    let mut reader = find_follow_up_reader(state, form, headers, payload, page).await?;
    let raw_message = payload
        .get("answers")
        .and_then(|a| a.get("message"))
        .and_then(Value::as_str)
        .or_else(|| payload.get("message").and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or("");
    if raw_message.is_empty() {
        return Err(PlatformError::BadData(
            "Write a message or attach a file before sending.".to_string(),
        ));
    }
    if raw_message.chars().count() > FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH {
        return Err(PlatformError::BadData(format!(
            "Message must be at most {FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH} characters."
        )));
    }

    // Auto-follow signed-in visitor replying under `allowSignedInVisitorsToSeeAllRequests`
    // if room remains (matching `FormFollowUp.reply`).
    let mut newly_minted: Option<(String, String)> = None;
    if reader.follower.is_none() {
        if let Some(email) = reader.signed_in_as.clone() {
            if reader.detail.record.followers.len() < FORM_FOLLOW_UP_MAX_PEOPLE {
                let fid = Uuid::new_v4().to_string();
                let tok = ou_crypto::generate_password_salt();
                reader
                    .detail
                    .record
                    .followers
                    .insert(fid.clone(), email.clone());
                reader.detail.record.stopped_emails.remove(&email);
                let follower_rec = FormFollowerRecord {
                    id: fid.clone(),
                    email: email.clone(),
                    name: None,
                    is_submitter: false,
                    access_token: Some(tok.clone()),
                    created_at: state.config.now(),
                };
                reader.detail.followers.push(follower_rec.clone());
                reader.follower = Some(follower_rec);
                reader.is_following = true;
                newly_minted = Some((fid, tok));
            }
        }
    }

    let author_email = reader
        .follower
        .as_ref()
        .map(|f| f.email.clone())
        .or_else(|| reader.signed_in_as.clone())
        .unwrap_or_default();
    let author_name = reader
        .follower
        .as_ref()
        .and_then(|f| f.name.clone())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| author_email.clone());

    reader.detail.record.replies.push(json!({
        "id": Uuid::new_v4().to_string(),
        "author": "Requester",
        "authorName": author_name,
        "authorEmail": author_email,
        "message": raw_message,
        "createdAt": state.config.now().to_rfc3339(),
    }));
    state
        .store
        .upsert_follow_up(reader.detail.record.clone())
        .await?;
    if let Some((fid, tok)) = newly_minted {
        state.store.set_follow_up_follower_token(&fid, &tok).await?;
    }

    // Email every other follower on the submission (`FormFollowUpMessage.hbs`).
    let request_title = if form.title.trim().is_empty() {
        "Form submission".to_string()
    } else {
        form.title.clone()
    };
    for person in &reader.detail.followers {
        if person.email.eq_ignore_ascii_case(&author_email) {
            continue;
        }
        let Some(ref tok) = person.access_token else {
            continue;
        };
        let request_url = build_form_follow_up_url(
            &state.config,
            form,
            &reader.detail.submission_id,
            &person.id,
            tok,
        );
        let mut vars = Map::new();
        vars.insert("formName".to_string(), json!(form.title));
        vars.insert("requestTitle".to_string(), json!(request_title));
        vars.insert("authorName".to_string(), json!(author_name));
        vars.insert("message".to_string(), json!(escape_xml(raw_message)));
        vars.insert("fileNames".to_string(), json!(""));
        vars.insert("requestUrl".to_string(), json!(request_url));
        vars.insert(
            "isSignInRequired".to_string(),
            json!(if form.require_sign_in { "true" } else { "" }),
        );
        send_form_follow_up_email(
            state,
            &form.project_id,
            &person.email,
            format!("New message on your request: {request_title}"),
            "FormFollowUpMessage.hbs",
            vars,
        )
        .await;
    }

    Ok(Json(build_public_follow_up_view(form, &reader)))
}

pub(super) fn platform_error_from_message_limit(error: MessageLimitError) -> PlatformError {
    match error {
        MessageLimitError::Thrown {
            error,
            retry_after_seconds,
        } => match (*error, retry_after_seconds) {
            (MessageLimitError::TooManyRequests(message), Some(retry_after_secs)) => {
                PlatformError::TooManyRequests {
                    message,
                    retry_after_secs,
                }
            }
            (other, _) => platform_error_from_message_limit(other),
        },
        MessageLimitError::TooManyRequests(message) => PlatformError::TooManyRequests {
            message,
            retry_after_secs: 1,
        },
        MessageLimitError::ServiceUnavailable(message) => PlatformError::ServiceUnavailable {
            message,
            retry_after_secs: None,
        },
        other => PlatformError::BadData(other.to_string()),
    }
}

pub(super) async fn handle_public_follow_up_add_person(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &RequestHeaders,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<Json<Value>, PlatformError> {
    let email = parse_follow_up_email(payload.get("email").and_then(Value::as_str))
        .ok_or_else(|| PlatformError::BadData("Enter a valid email address.".to_string()))?;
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

    let add_result: Result<(_, String, String, Option<String>), PlatformError> = async {
        let mut reader = find_follow_up_reader(state, form, headers, payload, page).await?;
        if reader
            .detail
            .record
            .followers
            .values()
            .any(|existing| existing.eq_ignore_ascii_case(&email))
        {
            return Err(PlatformError::BadData(
                "That email address is already following this request.".to_string(),
            ));
        }
        if reader.detail.record.followers.len() >= FORM_FOLLOW_UP_MAX_PEOPLE {
            return Err(PlatformError::BadData(format!(
                "At most {FORM_FOLLOW_UP_MAX_PEOPLE} people can follow one request."
            )));
        }
        let name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(ToString::to_string);
        let follower_id = Uuid::new_v4().to_string();
        let access_token = ou_crypto::generate_password_salt();
        reader
            .detail
            .record
            .followers
            .insert(follower_id.clone(), email.clone());
        reader.detail.record.stopped_emails.remove(&email);
        state
            .store
            .upsert_follow_up(reader.detail.record.clone())
            .await?;
        state
            .store
            .set_follow_up_follower_token(&follower_id, &access_token)
            .await?;
        Ok((reader, follower_id, access_token, name))
    }
    .await;

    let (mut reader, follower_id, access_token, name) = match add_result {
        Ok(added) => added,
        Err(err) => {
            state.message_limits.give_back(permit).await;
            return Err(err);
        }
    };

    // Email the newly added person their own follow-up link (`FormFollowUpPersonAdded.hbs`).
    let added_by = reader
        .follower
        .as_ref()
        .and_then(|f| f.name.clone())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| reader.follower.as_ref().map(|f| f.email.clone()))
        .or_else(|| reader.signed_in_as.clone())
        .unwrap_or_else(|| "Someone on the request".to_string());
    let request_url = build_form_follow_up_url(
        &state.config,
        form,
        &reader.detail.submission_id,
        &follower_id,
        &access_token,
    );
    let mut vars = Map::new();
    vars.insert("formName".to_string(), json!(form.title));
    vars.insert("requestTitle".to_string(), json!(form.title));
    vars.insert("addedBy".to_string(), json!(added_by));
    vars.insert("requestUrl".to_string(), json!(request_url));
    vars.insert(
        "isSignInRequired".to_string(),
        json!(if form.require_sign_in { "true" } else { "" }),
    );
    send_form_follow_up_email(
        state,
        &form.project_id,
        &email,
        format!("You were added to a request: {}", form.title),
        "FormFollowUpPersonAdded.hbs",
        vars,
    )
    .await;

    reader.detail.followers.push(FormFollowerRecord {
        id: follower_id,
        email,
        name,
        is_submitter: false,
        access_token: Some(access_token),
        created_at: state.config.now(),
    });
    Ok(Json(build_public_follow_up_view(form, &reader)))
}

pub(super) async fn handle_public_follow_up_stop(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<Json<Value>, PlatformError> {
    let mut reader = find_follow_up_reader(state, form, headers, payload, page).await?;
    let Some(follower) = reader.follower else {
        return Err(PlatformError::NotFound(
            FORM_FOLLOW_UP_NOT_AVAILABLE.to_string(),
        ));
    };
    reader.detail.record.followers.remove(&follower.id);
    reader
        .detail
        .record
        .stopped_emails
        .insert(follower.email.clone());
    state.store.upsert_follow_up(reader.detail.record).await?;
    Ok(Json(json!({})))
}

pub(super) async fn handle_public_follow_up_mine(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
) -> Result<Json<Value>, PlatformError> {
    let settings = state.store.get_form_security_settings(&form.id).await?;
    if !settings.enable_follow_ups || !form.require_sign_in {
        return Err(PlatformError::NotFound(
            FORM_FOLLOW_UP_NOT_AVAILABLE.to_string(),
        ));
    }
    let session = find_signed_in_form_session(state, form, headers, settings)
        .await?
        .ok_or_else(|| {
            PlatformError::NotAuthenticated(FORM_SIGN_IN_REQUIRED_MESSAGE.to_string())
        })?;
    let mut requests = requests_of_visitor(state, form, settings, &session.email).await?;
    requests.sort_by(|a, b| b.0.cmp(&a.0));
    let requests: Vec<Value> = requests
        .into_iter()
        .map(|(_, request)| Value::Object(request))
        .collect();
    Ok(Json(json!({
        "signedInAs": session.email,
        "requests": requests,
    })))
}

/// The requests sent through `form` that the visitor signed in with `email` may read
/// (`FormFollowUp.getMyRequests`), each with when anybody last wrote to it: the ones they
/// follow, or every one where the form shares them all.
pub(super) async fn requests_of_visitor(
    state: &PlatformDomainState,
    form: &FormRecord,
    settings: FormSecuritySettings,
    email: &str,
) -> Result<Vec<(String, Map<String, Value>)>, PlatformError> {
    let mut items = Vec::new();
    for detail in state.store.list_form_follow_ups(&form.id).await? {
        let is_following = detail
            .followers
            .iter()
            .any(|f| f.email.eq_ignore_ascii_case(email));
        if !is_following && !settings.allow_signed_in_visitors_to_see_all_requests {
            continue;
        }
        let last_activity = detail
            .record
            .replies
            .last()
            .and_then(|r| r.get("createdAt").and_then(Value::as_str))
            .map(ToString::to_string)
            .unwrap_or_else(|| detail.created_at.to_rfc3339());
        let request = Map::from_iter([
            ("submissionId".to_string(), json!(detail.submission_id)),
            ("recordId".to_string(), json!(detail.record.record_id)),
            ("recordType".to_string(), json!(detail.record.record_type)),
            (
                "submittedAt".to_string(),
                json!(detail.created_at.to_rfc3339()),
            ),
            ("lastActivityAt".to_string(), json!(last_activity)),
            ("isFollowing".to_string(), json!(is_following)),
        ]);
        items.push((last_activity, request));
    }
    Ok(items)
}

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

/// The follow-up of the incident, alert or scheduled maintenance a form's submission created,
/// for somebody who may use it so (`FormFollowUp.getForRecord`, `getRecordForChange`): its
/// record is read with the caller's own permissions, so a record their labels or its privacy
/// keep from them is not found. Reading takes reading the record's private notes too, and a
/// change a person who may edit the record.
pub(super) async fn staff_follow_up_record(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    record_type: &str,
    record_id: &str,
    usage: FollowUpUse,
) -> Result<FormFollowUpRecord, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(headers)?;
    let (record_table, notes_column) =
        follow_up_target_table_and_column(&canonical_follow_up_type(record_type))
            .ok_or_else(follow_up_record_not_found)?;
    let notes_table = format!("{record_table}InternalNote");
    let may_not_edit = || PlatformError::NotAuthorized(MAY_NOT_EDIT_FOLLOWED_RECORD.to_string());
    if let Some(pool) = state.store.pg_pool() {
        let (Some(id), Some(record_model), Some(notes_model)) = (
            id_of(record_id),
            find_table(record_table),
            find_table(&notes_table),
        ) else {
            return Err(follow_up_record_not_found());
        };
        let props = headers.props()?;
        let service = dashboard_pg_service(pool, state);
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
        } else {
            let may_edit = principal.user_id.is_some()
                && service
                    .find_one_updatable_by_id(record_model, id, &only_id, props)
                    .await
                    .is_ok_and(|found| found.is_some());
            if !may_edit {
                return Err(may_not_edit());
            }
        }
    } else if !principal.may(record_table, DatabaseRequestType::Read) {
        return Err(follow_up_record_not_found());
    } else if usage == FollowUpUse::Change
        && !principal.may(record_table, DatabaseRequestType::Update)
    {
        return Err(may_not_edit());
    }
    state
        .store
        .get_follow_up(record_type, record_id)
        .await?
        .filter(|record| record.project_id == project_id)
        .ok_or_else(follow_up_record_not_found)
}

pub(super) async fn staff_follow_up_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let rec = staff_follow_up_record(
        &state,
        &headers,
        &record_type,
        &record_id,
        FollowUpUse::Read,
    )
    .await?;
    Ok(Json(json!({ "followUp": rec })))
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
) -> Result<Json<Value>, PlatformError> {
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
    let mut rec = staff_follow_up_record(
        &state,
        &headers,
        &record_type,
        &record_id,
        FollowUpUse::Change,
    )
    .await?;
    rec.replies.push(json!({
        "id": Uuid::new_v4().to_string(),
        "staffUserId": principal.user_id,
        "message": message,
        "createdAt": state.config.now().to_rfc3339(),
    }));
    state.store.upsert_follow_up(rec.clone()).await?;
    Ok(Json(
        json!({ "replied": true, "replyCount": rec.replies.len() }),
    ))
}

pub(super) async fn staff_follow_up_add_person(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_products_on(&form_follow_up_record_products(&record_type))
        .await?;
    assert_can_write(&principal)?;
    let email = body
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.contains('@'))
        .ok_or_else(|| PlatformError::BadData("Valid email is required.".to_string()))?;
    let mut rec = staff_follow_up_record(
        &state,
        &headers,
        &record_type,
        &record_id,
        FollowUpUse::Change,
    )
    .await?;
    let follower_id = Uuid::new_v4().to_string();
    let access_token = ou_crypto::generate_password_salt();
    rec.followers.insert(follower_id.clone(), email.to_string());
    state.store.upsert_follow_up(rec).await?;
    state
        .store
        .set_follow_up_follower_token(&follower_id, &access_token)
        .await?;
    Ok(Json(json!({ "followerId": follower_id, "email": email })))
}

pub(super) async fn staff_follow_up_remove_person(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id, follower_id)): Path<(String, String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_products_on(&form_follow_up_record_products(&record_type))
        .await?;
    assert_can_write(&principal)?;
    let mut rec = staff_follow_up_record(
        &state,
        &headers,
        &record_type,
        &record_id,
        FollowUpUse::Change,
    )
    .await?;
    let removed = rec.followers.remove(&follower_id).is_some();
    state.store.upsert_follow_up(rec).await?;
    Ok(Json(
        json!({ "removed": removed, "followerId": follower_id }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caller::PlatformAuth;
    use crate::state::{FormSecuritySettings, InMemoryPlatformStore, PlatformDomainState};
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get;
    use axum::Router;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver};
    use ou_db_pg::{AuditEmitter, DbError, PgRow, WorkflowTriggerEmitter};
    use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
    use ou_notifications::email_log::EmailLogRow;
    use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
    use ou_notifications::email_settings::{
        EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
    };
    use ou_notifications::email_store::EmailStore;
    use ou_notifications::email_templates::EmailRenderSettings;
    use ou_notifications::notification_records::NotificationRecords;
    use ou_security::{
        DistinctRefusal, FormRateLimit, FormRateLimitConfig, InMemoryRateLimitStore,
        RateLimitStore, RateLimitStoreError,
    };
    use parking_lot::Mutex;
    use std::time::Duration;
    use tower::ServiceExt;

    #[derive(Debug)]
    struct FailingRateLimitStore;

    #[async_trait]
    impl RateLimitStore for FailingRateLimitStore {
        fn now_ms(&self) -> u64 {
            1_700_000_000_000
        }

        async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("valkey down".to_string()))
        }

        async fn increment_by(
            &self,
            _key: &str,
            _amount: u64,
            _ttl_secs: u64,
        ) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("valkey down".to_string()))
        }

        async fn decrement_by(
            &self,
            _key: &str,
            _amount: u64,
            _ttl_secs: u64,
        ) -> Result<u64, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("valkey down".to_string()))
        }

        async fn check_and_add_distinct(
            &self,
            _address_key: &str,
            _network_key: Option<&str>,
            _value: Option<&str>,
            _address_limit: u64,
            _network_limit: u64,
            _ttl_seconds: u64,
        ) -> Result<DistinctRefusal, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("valkey down".to_string()))
        }

        async fn claim_once(
            &self,
            _key: &str,
            _value: &str,
            _ttl_seconds: u64,
        ) -> Result<bool, RateLimitStoreError> {
            Err(RateLimitStoreError::Unavailable("valkey down".to_string()))
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    async fn anonymous_request_headers(
        state: Arc<PlatformDomainState>,
    ) -> Result<RequestHeaders, Box<dyn std::error::Error + Send + Sync>> {
        let captured: Arc<Mutex<Option<RequestHeaders>>> = Arc::new(Mutex::new(None));
        let cap = Arc::clone(&captured);
        let auth =
            PlatformAuth::new(Arc::new(InMemoryAuthResolver::default()) as Arc<dyn AuthResolver>);
        let router = crate::caller::with_callers(
            Router::new().route(
                "/capture",
                get(move |hdrs: RequestHeaders| {
                    let cap = Arc::clone(&cap);
                    async move {
                        *cap.lock() = Some(hdrs);
                        axum::http::StatusCode::OK
                    }
                }),
            ),
            auth,
        )
        .with_state(state);
        let req = Request::builder().uri("/capture").body(Body::empty())?;
        let _ = router.oneshot(req).await?;
        let hdrs = captured.lock().take().ok_or("captured headers")?;
        Ok(hdrs)
    }

    #[derive(Debug, Default)]
    struct MockEmailStore;

    #[async_trait]
    impl NotificationRecords for MockEmailStore {
        async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
            Ok(false)
        }
        async fn record_send_result(
            &self,
            _timeline_id: &str,
            _succeeded: bool,
            _status_message: &str,
        ) -> Result<bool, DbError> {
            Ok(true)
        }
    }

    #[async_trait]
    impl EmailStore for MockEmailStore {
        async fn saved_server_email_settings(
            &self,
        ) -> Result<Option<ServerEmailSettings>, DbError> {
            Ok(Some(ServerEmailSettings {
                email_server_type: Some("Custom SMTP".into()),
                smtp_host: Some("smtp.acme.test".into()),
                smtp_port: Some(587),
                smtp_username: Some("u".into()),
                smtp_password: Some("p".into()),
                smtp_from_email: Some("noreply@acme.test".into()),
                smtp_from_name: Some("Acme".into()),
                is_smtp_secure: Some(false),
                ..ServerEmailSettings::default()
            }))
        }
        async fn create_email_log(&self, _row: &EmailLogRow) -> Result<(), DbError> {
            Ok(())
        }
        async fn create_server_email_log(&self, _row: PgRow) -> Result<(), DbError> {
            Ok(())
        }
        async fn project_smtp_config(&self, _id: &str) -> Result<Option<PgRow>, DbError> {
            Ok(None)
        }
    }

    #[derive(Debug)]
    struct MockTransport {
        fail: bool,
        sent: Arc<Mutex<Vec<(String, String)>>>,
    }

    #[async_trait]
    impl MailTransport for MockTransport {
        fn provider_name(&self) -> &'static str {
            "MockSMTP"
        }
        async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
            if self.fail {
                return Err(EmailError::Validation("mock smtp failure".into()));
            }
            self.sent
                .lock()
                .push((message.to.clone(), message.subject.clone()));
            Ok(Some("id-1".into()))
        }
    }

    #[derive(Debug)]
    struct MockTransports {
        fail: bool,
        sent: Arc<Mutex<Vec<(String, String)>>>,
    }

    #[async_trait]
    impl MailTransports for MockTransports {
        async fn transport(
            &self,
            _server: &EmailServer,
            _timeout: Option<Duration>,
        ) -> Result<Box<dyn MailTransport>, EmailSendError> {
            Ok(Box::new(MockTransport {
                fail: self.fail,
                sent: Arc::clone(&self.sent),
            }))
        }
        fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
            Box::new(MockTransport {
                fail: self.fail,
                sent: Arc::clone(&self.sent),
            })
        }
    }

    #[derive(Default)]
    struct CapturingAudit {
        events: Mutex<Vec<AuditEvent>>,
    }

    #[async_trait]
    impl AuditEmitter for CapturingAudit {
        async fn emit_audit(&self, event: AuditEvent) {
            self.events.lock().push(event);
        }
    }

    #[derive(Default)]
    struct CapturingWorkflow {
        events: Mutex<Vec<WorkflowTriggerEvent>>,
    }

    #[async_trait]
    impl WorkflowTriggerEmitter for CapturingWorkflow {
        async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
            self.events.lock().push(event);
        }
    }

    type CapturedEmails = Arc<Mutex<Vec<(String, String)>>>;

    fn make_mail_service(fail: bool) -> (Arc<MailService>, CapturedEmails) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mail = Arc::new(MailService::new(
            Arc::new(MockEmailStore),
            Arc::new(MockTransports {
                fail,
                sent: Arc::clone(&sent),
            }),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://ou.test/admin".into(),
        ));
        (mail, sent)
    }

    #[test]
    fn message_limit_and_product_mapping_helpers_cover_all_variants() {
        assert!(matches!(
            platform_error_from_message_limit(MessageLimitError::Thrown {
                error: Box::new(MessageLimitError::TooManyRequests("slow".into())),
                retry_after_seconds: Some(42),
            }),
            PlatformError::TooManyRequests {
                retry_after_secs: 42,
                ..
            }
        ));
        assert!(matches!(
            platform_error_from_message_limit(MessageLimitError::Thrown {
                error: Box::new(MessageLimitError::ServiceUnavailable("down".into())),
                retry_after_seconds: None,
            }),
            PlatformError::ServiceUnavailable { .. }
        ));
        assert!(matches!(
            platform_error_from_message_limit(MessageLimitError::TooManyRequests("x".into())),
            PlatformError::TooManyRequests {
                retry_after_secs: 1,
                ..
            }
        ));
        assert!(matches!(
            platform_error_from_message_limit(MessageLimitError::BadData("bad".into())),
            PlatformError::BadData(_)
        ));
        assert_eq!(
            form_follow_up_record_products("Incident"),
            vec![ProductKey::Forms, ProductKey::Incidents]
        );
        assert_eq!(
            form_follow_up_record_products("alert"),
            vec![ProductKey::Forms, ProductKey::Alerts]
        );
        assert_eq!(
            form_follow_up_record_products("scheduled-maintenance"),
            vec![ProductKey::Forms, ProductKey::ScheduledMaintenance]
        );
        assert_eq!(
            form_follow_up_record_products("unknown"),
            vec![ProductKey::Forms]
        );
        assert!(read_follow_up_access(&json!({})).is_err());
        let ok_acc = read_follow_up_access(&json!({
            "access": { "credential": "c1", "submissionId": "s1" }
        }));
        assert!(ok_acc.is_ok());
    }

    #[tokio::test]
    async fn email_webhook_effects_and_public_follow_up_lifecycle_cover_all_branches() -> TestResult
    {
        // 1. Webhook SSRF / validation early returns
        for bad_url in [
            "not a url",
            "ftp://example.com/hook",
            "http://127.0.0.1:9999/hook",
            "http://localhost/hook",
            "http://169.254.169.254/latest",
        ] {
            dispatch_form_submission_webhook(bad_url, &json!({ "ok": true })).await;
        }

        // 2. Email send success + failure logging + Audit/Workflow emitters
        let (mail_ok, sent_ok) = make_mail_service(false);
        let (mail_fail, _) = make_mail_service(true);
        let audit = Arc::new(CapturingAudit::default());
        let workflow = Arc::new(CapturingWorkflow::default());

        let mem_store = Arc::new(InMemoryPlatformStore::new());
        let base_state = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState {
            store: Arc::clone(&mem_store) as Arc<dyn crate::state::PlatformStore>,
            mail_service: Some(mail_ok),
            audit_emitter: Some(Arc::clone(&audit) as Arc<dyn AuditEmitter>),
            workflow_emitter: Some(Arc::clone(&workflow) as Arc<dyn WorkflowTriggerEmitter>),
            ..base_state
        });

        let mut fail_state = PlatformDomainState::in_memory();
        fail_state.mail_service = Some(mail_fail);
        send_form_follow_up_email(
            &fail_state,
            "proj-1",
            "user@acme.test",
            "Subj".into(),
            "FormFollowUpStarted.hbs",
            Map::new(),
        )
        .await;

        let form = FormRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            share_key: "sk-1".into(),
            title: "Support Request".into(),
            target_type: "Incident".into(),
            is_enabled: true,
            require_sign_in: true,
            enable_follow_ups: true,
            success_message: Some("Thanks!".into()),
            fields: vec![
                json!({
                    "id": "f_title",
                    "source": "TargetField",
                    "label": "Title",
                    "targetField": "title",
                    "isRequired": true
                }),
                json!({
                    "id": "f_email",
                    "source": "Submitter",
                    "label": "Email",
                    "submitterField": "Email",
                    "isRequired": false
                }),
            ],
            target_settings: Some(json!({
                "webhookUrl": "http://127.0.0.1/blocked-ssrf"
            })),
            ..FormRecord::default()
        };
        mem_store.seed_form(form.clone());
        let sec_settings = FormSecuritySettings {
            enable_follow_ups: true,
            allow_signed_in_visitors_to_see_all_requests: true,
            ..FormSecuritySettings::default()
        };
        mem_store.seed_form_security_settings(&form.id, sec_settings);

        let headers = anonymous_request_headers(Arc::clone(&state)).await?;
        // Sign-in required rejects anonymous visitor
        assert!(
            submit_form_core(&state, &form, &headers, &json!({}), FormPage::Own)
                .await
                .is_err()
        );

        let page_alice = FormPage::StatusPage {
            id: "sp-1",
            reader: Some("alice@acme.test"),
        };
        // Bad payload / bad captchaToken / missing data envelope
        assert!(
            submit_form_core(&state, &form, &headers, &json!("str"), page_alice)
                .await
                .is_err()
        );
        assert!(submit_form_core(
            &state,
            &form,
            &headers,
            &json!({ "captchaToken": 123, "data": {} }),
            page_alice
        )
        .await
        .is_err());
        assert!(submit_form_core(
            &state,
            &form,
            &headers,
            &json!({ "captchaToken": "x".repeat(FORM_CAPTCHA_TOKEN_MAX_LENGTH + 1), "data": {} }),
            page_alice
        )
        .await
        .is_err());
        assert!(
            submit_form_core(&state, &form, &headers, &json!({}), page_alice)
                .await
                .is_err()
        );

        // Valid structured submission -> emits audit + workflow + creates follow-up + emails FormFollowUpStarted!
        let Json(sub_resp) = submit_form_core(
            &state,
            &form,
            &headers,
            &json!({ "data": { "answers": { "f_title": "Checkout 500" } } }),
            page_alice,
        )
        .await?;
        assert_eq!(sub_resp["successMessage"], json!("Thanks!"));
        assert!(sub_resp["followUp"]["submissionId"].as_str().is_some());
        let stored_follow_ups = state.store.list_form_follow_ups(&form.id).await?;
        assert_eq!(stored_follow_ups.len(), 1);
        let submission_id = stored_follow_ups[0].submission_id.clone();
        assert_eq!(audit.events.lock().len(), 1);
        assert_eq!(workflow.events.lock().len(), 1);
        assert_eq!(sent_ok.lock().len(), 1);

        // 3. Follow-up get / reply / add_person / stop for signed-in form!
        let raw_headers = HeaderMap::new();
        // Anonymous reader rejected with 401
        assert!(handle_public_follow_up_get(
            &state,
            &form,
            &raw_headers,
            &json!({ "access": { "submissionId": submission_id } }),
            FormPage::Own
        )
        .await
        .is_err());
        // Signed-in Alice fetches view by submissionId
        let Json(view) = handle_public_follow_up_get(
            &state,
            &form,
            &raw_headers,
            &json!({ "access": { "submissionId": submission_id } }),
            page_alice,
        )
        .await?;
        assert_eq!(view["isFollowing"], json!(true));
        let alice_fid = view["people"][0]["id"]
            .as_str()
            .ok_or("alice follower id")?
            .to_string();
        // Also fetch by credential's followerId prefix when require_sign_in == true!
        let fake_cred = format!("{alice_fid}-{}", "a".repeat(64));
        let Json(view_by_cred) = handle_public_follow_up_get(
            &state,
            &form,
            &raw_headers,
            &json!({ "access": { "credential": fake_cred } }),
            page_alice,
        )
        .await?;
        assert_eq!(view_by_cred["submissionId"], json!(submission_id));

        // Signed-in Bob (not yet following, allowed via allow_signed_in_visitors_to_see_all_requests)
        let page_bob = FormPage::StatusPage {
            id: "sp-1",
            reader: Some("bob@acme.test"),
        };
        let Json(bob_view) = handle_public_follow_up_get(
            &state,
            &form,
            &raw_headers,
            &json!({ "access": { "submissionId": submission_id } }),
            page_bob,
        )
        .await?;
        assert_eq!(bob_view["isFollowing"], json!(false));

        // Empty and too-long replies rejected; valid reply auto-follows Bob AND emails Alice!
        assert!(handle_public_follow_up_reply(
            &state,
            &form,
            &raw_headers,
            &json!({ "access": { "submissionId": submission_id }, "message": "   " }),
            page_bob
        )
        .await
        .is_err());
        assert!(handle_public_follow_up_reply(
            &state,
            &form,
            &raw_headers,
            &json!({
                "access": { "submissionId": submission_id },
                "message": "m".repeat(FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH + 1)
            }),
            page_bob
        )
        .await
        .is_err());
        let Json(replied) = handle_public_follow_up_reply(
            &state,
            &form,
            &raw_headers,
            &json!({ "access": { "submissionId": submission_id }, "message": "Investigating now!" }),
            page_bob,
        )
        .await?;
        assert_eq!(replied["isFollowing"], json!(true));
        assert_eq!(replied["messages"].as_array().map(Vec::len), Some(1));
        assert_eq!(sent_ok.lock().len(), 2);

        // Add person: invalid email, duplicate email (permit give-back), then Carol succeeds + emails Carol!
        assert!(handle_public_follow_up_add_person(
            &state,
            &form,
            &headers,
            &json!({ "access": { "submissionId": submission_id }, "email": "nope" }),
            page_alice
        )
        .await
        .is_err());
        assert!(handle_public_follow_up_add_person(
            &state,
            &form,
            &headers,
            &json!({ "access": { "submissionId": submission_id }, "email": "alice@acme.test" }),
            page_alice
        )
        .await
        .is_err());
        let Json(added) = handle_public_follow_up_add_person(
            &state,
            &form,
            &headers,
            &json!({
                "access": { "submissionId": submission_id },
                "email": "carol@acme.test",
                "name": "Carol"
            }),
            page_alice,
        )
        .await?;
        assert_eq!(added["people"].as_array().map(Vec::len), Some(3));
        assert_eq!(sent_ok.lock().len(), 3);

        // requests_of_visitor lists submission for alice
        let mine = requests_of_visitor(&state, &form, sec_settings, "alice@acme.test").await?;
        assert_eq!(mine.len(), 1);

        // Stop following removes Bob
        let _ = handle_public_follow_up_stop(
            &state,
            &form,
            &raw_headers,
            &json!({ "access": { "submissionId": submission_id } }),
            page_bob,
        )
        .await?;

        // 4. Unstructured (legacy) form submission + anonymous link credential follow-up
        let mut legacy_form = FormRecord {
            id: Uuid::new_v4().to_string(),
            project_id: form.project_id.clone(),
            share_key: "legacy-sk".into(),
            title: "Quick Form".into(),
            is_enabled: true,
            require_sign_in: false,
            enable_follow_ups: true,
            fields: Vec::new(),
            ..FormRecord::default()
        };
        mem_store.seed_form(legacy_form.clone());
        mem_store.seed_form_security_settings(&legacy_form.id, sec_settings);
        let Json(legacy_resp) = submit_form_core(
            &state,
            &legacy_form,
            &headers,
            &json!({ "answers": { "note": "hi" }, "submitterEmail": "anon@acme.test" }),
            FormPage::Own,
        )
        .await?;
        let anon_cred = legacy_resp["followUp"]["credential"]
            .as_str()
            .ok_or("anon cred")?
            .to_string();
        let Json(anon_view) = handle_public_follow_up_get(
            &state,
            &legacy_form,
            &raw_headers,
            &json!({ "access": { "credential": anon_cred } }),
            FormPage::Own,
        )
        .await?;
        assert_eq!(anon_view["isFollowing"], json!(true));
        // Wrong token rejected
        assert!(handle_public_follow_up_get(
            &state,
            &legacy_form,
            &raw_headers,
            &json!({ "access": { "credential": "bad-token" } }),
            FormPage::Own
        )
        .await
        .is_err());
        // Disabled follow-ups returns NotFound
        legacy_form.enable_follow_ups = false;
        mem_store.seed_form_security_settings(
            &legacy_form.id,
            FormSecuritySettings {
                enable_follow_ups: false,
                ..FormSecuritySettings::default()
            },
        );
        assert!(handle_public_follow_up_get(
            &state,
            &legacy_form,
            &raw_headers,
            &json!({ "access": { "credential": anon_cred } }),
            FormPage::Own
        )
        .await
        .is_err());

        // 5. Structured form error paths: missing/non-object data -> 400, per-form rate limit
        //    exhausted -> 429, rate limit counter unavailable -> 503.
        assert!(matches!(
            submit_structured_form(
                &state,
                &form,
                StructuredFormSubmissionInput {
                    headers: &headers,
                    payload: &json!({ "data": "not-an-object" }),
                    captcha_token: None,
                    settings: sec_settings,
                    verified_email: Some("alice@acme.test"),
                    status_page_id: None,
                },
            )
            .await,
            Err(PlatformError::BadData(_))
        ));

        let tight_cfg = FormRateLimitConfig {
            submit_per_form_limit: 1,
            ..FormRateLimitConfig::default()
        };
        let rl_store: Arc<dyn RateLimitStore> = Arc::new(InMemoryRateLimitStore::new());
        let limited_state = PlatformDomainState {
            store: Arc::clone(&mem_store) as Arc<dyn crate::state::PlatformStore>,
            form_rate_limit: FormRateLimit::new(Arc::clone(&rl_store), tight_cfg),
            ..PlatformDomainState::in_memory()
        };
        // First submission consumes the 1/hr allowance, second hits 429 TooManyRequests.
        let _ = submit_structured_form(
            &limited_state,
            &form,
            StructuredFormSubmissionInput {
                headers: &headers,
                payload: &json!({ "data": { "answers": { "f_title": "First" } } }),
                captcha_token: None,
                settings: sec_settings,
                verified_email: Some("alice@acme.test"),
                status_page_id: None,
            },
        )
        .await?;
        assert!(matches!(
            submit_structured_form(
                &limited_state,
                &form,
                StructuredFormSubmissionInput {
                    headers: &headers,
                    payload: &json!({ "data": { "answers": { "f_title": "Second" } } }),
                    captcha_token: None,
                    settings: sec_settings,
                    verified_email: Some("alice@acme.test"),
                    status_page_id: None,
                },
            )
            .await,
            Err(PlatformError::TooManyRequests { .. })
        ));

        let unavailable_state = PlatformDomainState {
            store: Arc::clone(&mem_store) as Arc<dyn crate::state::PlatformStore>,
            form_rate_limit: FormRateLimit::new(
                Arc::new(FailingRateLimitStore),
                FormRateLimitConfig::default(),
            ),
            ..PlatformDomainState::in_memory()
        };
        assert!(matches!(
            submit_structured_form(
                &unavailable_state,
                &form,
                StructuredFormSubmissionInput {
                    headers: &headers,
                    payload: &json!({ "data": { "answers": { "f_title": "Third" } } }),
                    captcha_token: None,
                    settings: sec_settings,
                    verified_email: Some("alice@acme.test"),
                    status_page_id: None,
                },
            )
            .await,
            Err(PlatformError::ServiceUnavailable { .. })
        ));

        Ok(())
    }
}
