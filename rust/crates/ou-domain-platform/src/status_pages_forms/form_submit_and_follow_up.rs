use super::*;
use crate::pg_forms_security::canonical_follow_up_type;
use crate::pg_store::{failed, id_of, SYSTEM_ACTOR};
use crate::public_form::{
    build_public_form, create_form_target_and_submission_with_service,
    get_form_questions_for_template, insert_form_branding, pg_create_target_internal_note,
    pg_delete_stored_files, pg_load_form_build_inputs, pg_store_one_submission_file,
    read_form_fields, resolve_hidden_template_answers, sort_form_answers,
    validate_follow_up_reply_files, validate_form_submission, CreatedFormSubmission,
    FormTargetSubmissionInput, FormTargetType, SortedFormAnswers, TargetInternalNoteInput,
    FORM_SUBMISSION_BODY_MESSAGE,
};
use crate::state::{
    FormFollowUpDetail, FormFollowUpRecord, FormFollowerRecord, FormRecord, FormSecuritySettings,
    PlatformDomainState,
};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, Method};
use axum::Json;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use ou_crypto::encrypt;
use ou_db_pg::{AuditEvent, InteractionProps, WorkflowTriggerEvent};
use ou_domain_core::message_limits::MessageKind;
use ou_domain_core::MessageLimitError;
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::{is_forbidden_hostname, is_private_hostname, SsrfPolicy};
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_security::{sanitize_key_segment, RateLimitDecision};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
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
                workflow_run_as_audit: None,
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
    status_page_id: Option<&'a str>,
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
        status_page_id,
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
    let request_title = format_title_with_reference(&created.title, created.reference.as_deref());
    let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
        state,
        form,
        &created.submission_id,
        &follower_id.to_string(),
        &access_token,
        status_page_id,
    )
    .await;
    let mut vars = Map::new();
    vars.insert("formName".to_string(), json!(form.title.trim()));
    vars.insert("requestTitle".to_string(), json!(request_title));
    vars.insert("requestUrl".to_string(), json!(request_url));
    vars.insert(
        "isSignInRequired".to_string(),
        json!(if is_sign_in_required { "true" } else { "" }),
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

    let created = create_form_target_and_submission_with_service(
        state.store.pg_pool(),
        state.hooked_service.as_deref(),
        FormTargetSubmissionInput {
            form,
            built: &built,
            answers: &answers,
            sorted: &sorted,
            template_name: matched_template.map(|t| t.name.as_str()),
            status_page_id,
        },
    )
    .await?;

    emit_structured_form_submission_effects(state, form, &created, &sorted, &answers).await;
    let follow_up_json = create_structured_form_follow_up(
        state,
        form,
        StructuredFormFollowUpInput {
            settings,
            verified_email,
            status_page_id,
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

/// Builds Node's `PublicFormRequest` wire response (`FormFollowUp.buildRequest`).
pub(super) async fn build_public_follow_up_view(
    state: &PlatformDomainState,
    form: &FormRecord,
    reader: &VerifiedFollowUpReader,
) -> Value {
    let reader_id = reader
        .follower
        .as_ref()
        .map(|f| f.id.as_str())
        .unwrap_or("");
    let reader_email_lower = reader
        .follower
        .as_ref()
        .map(|f| f.email.as_str())
        .or(reader.signed_in_as.as_deref())
        .unwrap_or("")
        .to_ascii_lowercase();

    let to_person = |person: &FormFollowerRecord| -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::String(person.id.clone()));
        if let Some(name) = person
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            obj.insert("name".to_string(), Value::String(name.to_string()));
        }
        obj.insert("email".to_string(), Value::String(person.email.clone()));
        obj.insert("isSubmitter".to_string(), Value::Bool(person.is_submitter));
        obj.insert(
            "isYou".to_string(),
            Value::Bool(!reader_id.is_empty() && person.id.eq_ignore_ascii_case(reader_id)),
        );
        Value::Object(obj)
    };

    let people: Vec<Value> = reader.detail.followers.iter().map(to_person).collect();
    let you = match &reader.follower {
        Some(f) => to_person(f),
        None => json!({
            "id": "",
            "email": reader.signed_in_as.as_deref().unwrap_or(""),
            "isSubmitter": false,
            "isYou": true,
        }),
    };

    let facts = read_record_facts(
        state.store.pg_pool(),
        &reader.detail.record.record_type,
        &reader.detail.record.record_id,
    )
    .await;
    let state_changes: Vec<Value> = read_record_state_changes(
        state.store.pg_pool(),
        &reader.detail.record.record_type,
        &reader.detail.record.record_id,
    )
    .await
    .iter()
    .map(PublicFormRequestStateChange::to_json)
    .collect();

    let messages: Vec<Value> = reader
        .detail
        .record
        .replies
        .iter()
        .map(|reply| {
            let author = if reply.get("author").and_then(Value::as_str) == Some("Team") {
                "Team"
            } else {
                "Requester"
            };
            let msg_follower_id = reply
                .get("formSubmissionFollowerId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let msg_author_email = reply
                .get("authorEmail")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let is_you = if author == "Team" {
                false
            } else if let (false, Some(fid)) = (reader_id.is_empty(), msg_follower_id) {
                fid.eq_ignore_ascii_case(reader_id)
            } else if !reader_email_lower.is_empty() {
                msg_author_email.is_some_and(|e| e.eq_ignore_ascii_case(&reader_email_lower))
            } else {
                false
            };
            let text = reply
                .get("text")
                .or_else(|| reply.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let files: Vec<Value> = reply
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|f| {
                            let name = f
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())?;
                            let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
                            Some(json!({ "name": name, "size": size }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({
                "id": reply.get("id").and_then(Value::as_str).unwrap_or(""),
                "createdAt": reply.get("createdAt").and_then(Value::as_str).unwrap_or(""),
                "author": author,
                "authorName": reply.get("authorName").and_then(Value::as_str).unwrap_or("").trim(),
                "isYou": is_you,
                "text": text,
                "files": files,
            })
        })
        .collect();

    let answers = format_follow_up_answers(&reader.detail.record.answers);
    let title = get_request_title(
        form,
        reader.detail.title.as_deref(),
        &reader.detail.record.answers,
    );
    let state_json = facts
        .as_ref()
        .and_then(|f| f.state.as_ref())
        .map(PublicFormRequestState::to_json)
        .unwrap_or(Value::Null);

    let mut obj = Map::new();
    obj.insert(
        "submissionId".to_string(),
        Value::String(reader.detail.submission_id.clone()),
    );
    obj.insert(
        "formName".to_string(),
        Value::String(form.title.trim().to_string()),
    );
    insert_form_branding(&mut obj, form);
    obj.insert("title".to_string(), Value::String(title));
    if let Some(reference) = facts
        .as_ref()
        .and_then(|f| f.reference.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        obj.insert(
            "reference".to_string(),
            Value::String(reference.to_string()),
        );
    }
    obj.insert(
        "submittedAt".to_string(),
        Value::String(reader.detail.created_at.to_rfc3339()),
    );
    obj.insert("state".to_string(), state_json);
    obj.insert("answers".to_string(), Value::Array(answers));
    obj.insert("messages".to_string(), Value::Array(messages));
    obj.insert("stateChanges".to_string(), Value::Array(state_changes));
    obj.insert("people".to_string(), Value::Array(people));
    obj.insert("you".to_string(), you);
    obj.insert("isFollowing".to_string(), Value::Bool(reader.is_following));
    obj.insert(
        "canAddPeople".to_string(),
        Value::Bool(reader.detail.followers.len() < FORM_FOLLOW_UP_MAX_PEOPLE),
    );
    if let Some(signed_in_as) = reader
        .signed_in_as
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        obj.insert(
            "signedInAs".to_string(),
            Value::String(signed_in_as.to_string()),
        );
    }
    Value::Object(obj)
}

pub(super) async fn handle_public_follow_up_get(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<Json<Value>, PlatformError> {
    let reader = find_follow_up_reader(state, form, headers, payload, page).await?;
    Ok(Json(
        build_public_follow_up_view(state, form, &reader).await,
    ))
}

const FORM_FOLLOW_UP_MAX_REPLY_FILES: usize = 5;
pub(super) const FORM_FOLLOW_UP_NAME_MAX_LENGTH: usize = 100;
pub(super) const FORM_FOLLOW_UP_OFF_MESSAGE: &str =
    "Follow-ups are turned off on this form, so new replies and followers cannot be added.";

pub(super) fn internal_note_spec(
    record_type: &str,
) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    match canonical_follow_up_type(record_type).as_str() {
        "Incident" => Some((
            "IncidentInternalNote",
            "incidentId",
            "IncidentInternalNoteFile",
            "incidentInternalNoteId",
        )),
        "Alert" => Some((
            "AlertInternalNote",
            "alertId",
            "AlertInternalNoteFile",
            "alertInternalNoteId",
        )),
        "ScheduledMaintenance" => Some((
            "ScheduledMaintenanceInternalNote",
            "scheduledMaintenanceId",
            "ScheduledMaintenanceInternalNoteFile",
            "scheduledMaintenanceInternalNoteId",
        )),
        _ => None,
    }
}

fn format_follow_up_visitor_note(
    form_name: &str,
    author_name: Option<&str>,
    author_email: &str,
    message: &str,
) -> String {
    let clean_form = form_name.trim();
    let form_part = if clean_form.is_empty() {
        "a form".to_string()
    } else {
        format!("the form **{clean_form}**")
    };
    let name = author_name.map(str::trim).filter(|s| !s.is_empty());
    let email = author_email.trim();
    let sentence = match (name, email.is_empty()) {
        (Some(n), false) => format!("{n} (<{email}>) wrote on this request through {form_part}:"),
        (Some(n), true) => format!("{n} wrote on this request through {form_part}:"),
        (None, false) => format!("<{email}> wrote on this request through {form_part}:"),
        (None, true) => format!("Somebody following this request wrote through {form_part}:"),
    };
    let body = message.trim();
    if body.is_empty() {
        format!("{sentence}\n\nThey sent the attached files.")
    } else {
        format!("{sentence}\n\n{body}")
    }
}

pub(super) fn format_follow_up_reply_note(message: &str) -> String {
    format!(
        "**Sent to the people following this request:**\n\n{}",
        message.trim()
    )
}

fn extract_reply_files(payload: &Value) -> Vec<&Value> {
    let raw = payload
        .get("answers")
        .and_then(|a| a.get("files"))
        .or_else(|| payload.get("files"));
    match raw {
        Some(Value::Array(items)) => items.iter().filter(|v| v.is_object()).collect(),
        Some(obj @ Value::Object(_)) => vec![obj],
        _ => Vec::new(),
    }
}

pub(super) fn normalize_follow_up_file_entry(val: &Value) -> Option<Value> {
    let obj = val.as_object()?;
    let file_id = obj
        .get("fileId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("attachment");
    let file_type = obj
        .get("fileType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("application/octet-stream");
    let size = obj
        .get("size")
        .or_else(|| obj.get("sizeInBytes"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(json!({
        "fileId": file_id,
        "name": name,
        "fileType": file_type,
        "size": size,
    }))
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
    let raw_files = extract_reply_files(payload);
    if raw_message.is_empty() && raw_files.is_empty() {
        return Err(PlatformError::BadData(
            "Write a message, or attach a file.".to_string(),
        ));
    }
    if raw_message.chars().count() > FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH {
        return Err(PlatformError::BadData(format!(
            "Message must be at most {FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH} characters."
        )));
    }
    if raw_files.len() > FORM_FOLLOW_UP_MAX_REPLY_FILES {
        return Err(PlatformError::BadData(format!(
            "Attach at most {FORM_FOLLOW_UP_MAX_REPLY_FILES} files per message."
        )));
    }
    let validated_files =
        validate_follow_up_reply_files(&raw_files, FORM_FOLLOW_UP_MAX_REPLY_FILES)
            .map_err(PlatformError::BadData)?;

    // Verify target record still exists before consuming hourly allowance or storing files
    // (`FormFollowUp.reply`: a deleted target cannot take new messages).
    if let Some(pool) = state.store.pg_pool() {
        if read_record_facts(
            Some(pool),
            &reader.detail.record.record_type,
            &reader.detail.record.record_id,
        )
        .await
        .is_none()
        {
            return Err(PlatformError::BadData(
                FORM_FOLLOW_UP_RECORD_GONE_MESSAGE.to_string(),
            ));
        }
    }

    // Count visitor replies against the form's shared hourly submission ceiling
    // (`FormRateLimit.reserveFormSubmission`).
    reserve_per_form_hourly_submission(state, form).await?;

    // Store validated reply files into `"File"` on PostgreSQL (or keep metadata in memory).
    // `stored_file_ids` strictly holds ONLY UUIDs freshly inserted during this request
    // (`A5-T3-03`), never caller-supplied IDs.
    let mut stored_files: Vec<Value> = Vec::new();
    let mut stored_file_ids: Vec<Uuid> = Vec::new();
    let mut file_names: Vec<String> = Vec::new();
    if let (Some(pool), Some(project_uuid)) = (state.store.pg_pool(), id_of(&form.project_id)) {
        for item in &validated_files {
            match pg_store_one_submission_file(pool, project_uuid, item).await {
                Ok(Some((val, fid))) => {
                    if let Some(name) = val.get("name").and_then(Value::as_str) {
                        file_names.push(name.to_string());
                    }
                    stored_file_ids.push(fid);
                    stored_files.push(normalize_follow_up_file_entry(&val).unwrap_or(val));
                }
                Ok(None) => {
                    pg_delete_stored_files(pool, project_uuid, &stored_file_ids).await;
                    return Err(PlatformError::BadData(
                        "Uploaded file entry could not be stored.".to_string(),
                    ));
                }
                Err(err) => {
                    pg_delete_stored_files(pool, project_uuid, &stored_file_ids).await;
                    return Err(err);
                }
            }
        }
    } else {
        for item in &validated_files {
            if let Some(name) = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let decoded_len = item
                    .get("data")
                    .and_then(Value::as_str)
                    .and_then(|d| BASE64_STANDARD.decode(d).ok())
                    .map(|b| b.len() as u64)
                    .unwrap_or(0);
                file_names.push(name.trim().to_string());
                stored_files.push(json!({
                    "fileId": Uuid::new_v4().to_string(),
                    "name": name.trim(),
                    "fileType": item.get("fileType").and_then(Value::as_str).unwrap_or("application/octet-stream"),
                    "size": decoded_len,
                }));
            }
        }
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
    let follower_name = reader
        .follower
        .as_ref()
        .and_then(|f| f.name.clone())
        .filter(|n| !n.trim().is_empty());
    let author_name = follower_name
        .clone()
        .unwrap_or_else(|| author_email.clone());

    let sanitized_message = if raw_message.is_empty() {
        String::new()
    } else {
        ou_markdown::FeedMarkdown::written_outside(raw_message).to_string()
    };
    let mut reply_obj = Map::new();
    reply_obj.insert("id".to_string(), json!(Uuid::new_v4().to_string()));
    reply_obj.insert("author".to_string(), json!("Requester"));
    reply_obj.insert("authorName".to_string(), json!(author_name));
    reply_obj.insert("authorEmail".to_string(), json!(author_email));
    if let Some(ref follower) = reader.follower {
        reply_obj.insert("formSubmissionFollowerId".to_string(), json!(follower.id));
    }
    reply_obj.insert("message".to_string(), json!(sanitized_message));
    reply_obj.insert("files".to_string(), json!(stored_files));
    reply_obj.insert(
        "createdAt".to_string(),
        json!(state.config.now().to_rfc3339()),
    );
    reader.detail.record.replies.push(Value::Object(reply_obj));
    if let Err(err) = state
        .store
        .upsert_follow_up(reader.detail.record.clone())
        .await
    {
        if let (Some(pool), Some(project_uuid)) = (state.store.pg_pool(), id_of(&form.project_id)) {
            pg_delete_stored_files(pool, project_uuid, &stored_file_ids).await;
        }
        return Err(err);
    }
    if let Some((fid, tok)) = newly_minted {
        state.store.set_follow_up_follower_token(&fid, &tok).await?;
    }

    // Write a private internal note on the target record with attachments so responders and
    // record hooks (owner notifications, workspace threads) receive the visitor's reply.
    if let (Some(pool), Some(project_uuid), Some(target_uuid), Some((nt, fk, jt, jfk))) = (
        state.store.pg_pool(),
        id_of(&form.project_id),
        id_of(&reader.detail.record.record_id),
        internal_note_spec(&reader.detail.record.record_type),
    ) {
        let note_body = format_follow_up_visitor_note(
            &form.title,
            follower_name.as_deref(),
            &author_email,
            raw_message,
        );
        if let Err(err) = pg_create_target_internal_note(
            pool,
            state.hooked_service.as_deref(),
            TargetInternalNoteInput {
                table_name: nt,
                fk_column: fk,
                join_table: jt,
                join_fk_column: jfk,
                project_uuid,
                target_uuid,
                note_body: &note_body,
                attachment_file_ids: &stored_file_ids,
                props: InteractionProps::root(),
            },
        )
        .await
        {
            tracing::error!(
                submission_id = %reader.detail.submission_id,
                error = %err,
                "FormFollowUp: could not write visitor follow-up reply note on target record"
            );
        }
    }

    // Email every other follower on the submission (`FormFollowUpMessage.hbs`).
    let request_title = get_request_title(
        form,
        reader.detail.title.as_deref(),
        &reader.detail.record.answers,
    );
    let message_html = if sanitized_message.is_empty() {
        String::new()
    } else {
        ou_markdown::render_email_markdown(&sanitized_message)
    };
    let joined_file_names = file_names.join(", ");
    let author_follower_id = reader.follower.as_ref().map(|f| f.id.as_str());
    for person in &reader.detail.followers {
        if author_follower_id.is_some_and(|fid| person.id.eq_ignore_ascii_case(fid))
            || person.email.eq_ignore_ascii_case(&author_email)
        {
            continue;
        }
        let tok = person.access_token.as_deref().unwrap_or("");
        let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
            state,
            form,
            &reader.detail.submission_id,
            &person.id,
            tok,
            reader.detail.status_page_id.as_deref(),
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
        vars.insert("fileNames".to_string(), json!(joined_file_names));
        vars.insert("requestUrl".to_string(), json!(request_url));
        vars.insert(
            "isSignInRequired".to_string(),
            json!(if is_sign_in_required { "true" } else { "" }),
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

    Ok(Json(
        build_public_follow_up_view(state, form, &reader).await,
    ))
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
        reserve_per_form_hourly_submission(state, form).await?;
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
    let request_title = get_request_title(
        form,
        reader.detail.title.as_deref(),
        &reader.detail.record.answers,
    );
    let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
        state,
        form,
        &reader.detail.submission_id,
        &follower_id,
        &access_token,
        reader.detail.status_page_id.as_deref(),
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
        state,
        &form.project_id,
        &email,
        format!("You were added to a request: {request_title}"),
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
    Ok(Json(
        build_public_follow_up_view(state, form, &reader).await,
    ))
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
    let mut response = Map::new();
    response.insert(
        "formName".to_string(),
        Value::String(form.title.trim().to_string()),
    );
    insert_form_branding(&mut response, form);
    response.insert("signedInAs".to_string(), Value::String(session.email));
    response.insert(
        "showsAllRequests".to_string(),
        Value::Bool(settings.allow_signed_in_visitors_to_see_all_requests),
    );
    response.insert("requests".to_string(), Value::Array(requests));
    Ok(Json(Value::Object(response)))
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
        let facts = read_record_facts(
            state.store.pg_pool(),
            &detail.record.record_type,
            &detail.record.record_id,
        )
        .await;
        let title = get_request_title(form, detail.title.as_deref(), &detail.record.answers);
        let state_json = facts
            .as_ref()
            .and_then(|f| f.state.as_ref())
            .map(PublicFormRequestState::to_json)
            .unwrap_or(Value::Null);
        let mut request = Map::new();
        request.insert(
            "submissionId".to_string(),
            Value::String(detail.submission_id),
        );
        request.insert("title".to_string(), Value::String(title));
        if let Some(reference) = facts
            .as_ref()
            .and_then(|f| f.reference.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            request.insert(
                "reference".to_string(),
                Value::String(reference.to_string()),
            );
        }
        request.insert(
            "submittedAt".to_string(),
            Value::String(detail.created_at.to_rfc3339()),
        );
        request.insert(
            "lastActivityAt".to_string(),
            Value::String(last_activity.clone()),
        );
        request.insert("state".to_string(), state_json);
        request.insert("isFollowing".to_string(), Value::Bool(is_following));
        items.push((last_activity, request));
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caller::PlatformAuth;
    use crate::pg_store::PgPlatformStore;
    use crate::state::{
        FormSecuritySettings, InMemoryPlatformStore, PlatformConfig, PlatformDomainState,
    };
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use http_body_util::BodyExt as _;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_cache::LocalCacheBackend;
    use ou_config::EnvSource;
    use ou_db_pg::server_products::ProductKey;
    use ou_db_pg::{
        AuditEmitter, CreateBy, DbError, HookContext, ModelEventEmitters, ModelHooks, OnCreate,
        PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
        UserPermission, UserTenantAccessPermission, WorkflowTriggerEmitter,
    };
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
    use std::sync::Arc;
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

    type RecordedCreates = Arc<Mutex<Vec<(String, Map<String, Value>)>>>;

    #[derive(Debug, Default)]
    struct SpyCreateHooks {
        created_tables: RecordedCreates,
    }

    #[async_trait]
    impl ModelHooks for SpyCreateHooks {
        async fn on_before_create(
            &self,
            ctx: HookContext<'_>,
            create_by: CreateBy,
        ) -> Result<OnCreate, DbError> {
            self.created_tables.lock().push((
                ctx.table.table_name.to_string(),
                create_by.misc_data_props.clone(),
            ));
            Ok(OnCreate::new(create_by))
        }
    }

    async fn seed_form_test_project(
        pool: &sqlx::PgPool,
    ) -> Result<(Uuid, Uuid, Uuid, Uuid, Uuid, Uuid, Uuid), Box<dyn std::error::Error + Send + Sync>>
    {
        let project = Uuid::new_v4();
        let owner_user = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();
        let inc_state = Uuid::new_v4();
        let alert_sev = Uuid::new_v4();
        let alert_state = Uuid::new_v4();
        let sm_state = Uuid::new_v4();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "createdAt", "updatedAt") VALUES ($1, 1, 'Forms Lab', $2, 'growth-plan', NOW(), NOW())"#)
            .bind(project)
            .bind(format!("forms-lab-{}", project.simple()))
            .execute(pool)
            .await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt") VALUES ($1, 1, 'staff@acme.test', 'Staff Alice', $2, NOW(), NOW())"#)
            .bind(owner_user)
            .bind(format!("staff-{}", owner_user.simple()))
            .execute(pool)
            .await?;
        let team_id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Ops', $3, NOW(), NOW())"#)
            .bind(team_id)
            .bind(project)
            .bind(format!("team-{}", team_id.simple()))
            .execute(pool)
            .await?;
        sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt") VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#)
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(team_id)
            .bind(owner_user)
            .execute(pool)
            .await?;
        sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1, NOW(), NOW())"#)
            .bind(inc_sev)
            .bind(project)
            .execute(pool)
            .await?;
        sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Created', 'created', '#ef4444', 1, true, NOW(), NOW())"#)
            .bind(inc_state)
            .bind(project)
            .execute(pool)
            .await?;
        sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1, NOW(), NOW())"#)
            .bind(alert_sev)
            .bind(project)
            .execute(pool)
            .await?;
        sqlx::query(r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Created', '#ef4444', 1, true, NOW(), NOW())"#)
            .bind(alert_state)
            .bind(project)
            .execute(pool)
            .await?;
        sqlx::query(r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Scheduled', 'scheduled', '#2563eb', 1, true, NOW(), NOW())"#)
            .bind(sm_state)
            .bind(project)
            .execute(pool)
            .await?;
        Ok((
            project,
            owner_user,
            inc_sev,
            inc_state,
            alert_sev,
            alert_state,
            sm_state,
        ))
    }

    /// Regression test for `#16561` (`R3-T3-01`): submitting public Forms targeting `Incident`,
    /// `Alert`, and `ScheduledMaintenance` routes target & initial internal-note creation through
    /// `PgService::create_with` (`state.hooked_service`) so ALL model hooks execute!
    #[tokio::test]
    async fn public_form_submissions_execute_model_hooks_for_incident_alert_and_maintenance_pg(
    ) -> TestResult {
        let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let (project, owner_user, inc_sev, _inc_state, alert_sev, _alert_state, _sm_state) =
            seed_form_test_project(&pool).await?;

        let spy = Arc::new(SpyCreateHooks::default());
        let mut hooks = PgHookRegistry::new();
        for table in [
            "Incident",
            "IncidentInternalNote",
            "Alert",
            "AlertInternalNote",
            "ScheduledMaintenance",
            "ScheduledMaintenanceInternalNote",
        ] {
            hooks.register(table, Arc::clone(&spy) as Arc<dyn ModelHooks>)?;
        }
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));

        let config = PlatformConfig::default();
        let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
        let state = Arc::new(
            PlatformDomainState::for_server(
                config,
                store,
                Arc::new(InMemoryRateLimitStore::new()),
                Arc::new(LocalCacheBackend::new(64)),
                ModelEventEmitters::recording(),
                &EnvSource::default(),
            )
            .with_hooked_service(pg_service),
        );
        let headers = anonymous_request_headers(Arc::clone(&state)).await?;
        let sec = FormSecuritySettings {
            enable_follow_ups: true,
            ..FormSecuritySettings::default()
        };

        // 1. Incident form
        let inc_form_id = Uuid::new_v4();
        let inc_share = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "version", "projectId", "name", "shareKey", "targetType", "isEnabled", "enableFollowUps", "fields", "targetSettings", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Report Incident', $3, 'Incident', true, true, $4, $5, NOW(), NOW())"#,
        )
        .bind(inc_form_id)
        .bind(project)
        .bind(inc_share)
        .bind(json!([
            { "id": "f_title", "source": "TargetField", "label": "Title", "targetField": "title", "isRequired": true },
            { "id": "f_details", "source": "Question", "label": "Details", "type": "Text", "isRequired": false }
        ]))
        .bind(json!({ "incidentSeverityId": inc_sev.to_string(), "ownerUserIds": [owner_user.to_string()] }))
        .execute(&pool)
        .await?;
        let inc_form = state
            .store
            .get_form(&inc_form_id.to_string())
            .await?
            .ok_or("incident form missing")?;
        let _ = submit_structured_form(
            &state,
            &inc_form,
            StructuredFormSubmissionInput {
                headers: &headers,
                payload: &json!({ "data": { "answers": { "f_title": "Checkout down", "f_details": "500 on /pay" } } }),
                captcha_token: None,
                settings: sec,
                verified_email: Some("reporter@acme.test"),
                status_page_id: None,
            },
        )
        .await?;

        // 2. Alert form
        let alert_form_id = Uuid::new_v4();
        let alert_share = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "version", "projectId", "name", "shareKey", "targetType", "isEnabled", "enableFollowUps", "fields", "targetSettings", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Report Alert', $3, 'Alert', true, true, $4, $5, NOW(), NOW())"#,
        )
        .bind(alert_form_id)
        .bind(project)
        .bind(alert_share)
        .bind(json!([
            { "id": "f_title", "source": "TargetField", "label": "Title", "targetField": "title", "isRequired": true },
            { "id": "f_details", "source": "Question", "label": "Details", "type": "Text", "isRequired": false }
        ]))
        .bind(json!({ "alertSeverityId": alert_sev.to_string(), "ownerUserIds": [owner_user.to_string()] }))
        .execute(&pool)
        .await?;
        let alert_form = state
            .store
            .get_form(&alert_form_id.to_string())
            .await?
            .ok_or("alert form missing")?;
        let _ = submit_structured_form(
            &state,
            &alert_form,
            StructuredFormSubmissionInput {
                headers: &headers,
                payload: &json!({ "data": { "answers": { "f_title": "High latency", "f_details": "p99 > 2s" } } }),
                captcha_token: None,
                settings: sec,
                verified_email: Some("reporter@acme.test"),
                status_page_id: None,
            },
        )
        .await?;

        // 3. ScheduledMaintenance form
        let sm_form_id = Uuid::new_v4();
        let sm_share = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "version", "projectId", "name", "shareKey", "targetType", "isEnabled", "enableFollowUps", "fields", "targetSettings", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Request Maint', $3, 'ScheduledMaintenance', true, true, $4, $5, NOW(), NOW())"#,
        )
        .bind(sm_form_id)
        .bind(project)
        .bind(sm_share)
        .bind(json!([
            { "id": "f_title", "source": "TargetField", "label": "Title", "targetField": "title", "isRequired": true },
            { "id": "f_start", "source": "TargetField", "label": "Starts At", "targetField": "startsAt", "isRequired": true },
            { "id": "f_end", "source": "TargetField", "label": "Ends At", "targetField": "endsAt", "isRequired": true },
            { "id": "f_details", "source": "Question", "label": "Details", "type": "Text", "isRequired": false }
        ]))
        .bind(json!({ "ownerUserIds": [owner_user.to_string()] }))
        .execute(&pool)
        .await?;
        let sm_form = state
            .store
            .get_form(&sm_form_id.to_string())
            .await?
            .ok_or("sm form missing")?;
        let _ = submit_structured_form(
            &state,
            &sm_form,
            StructuredFormSubmissionInput {
                headers: &headers,
                payload: &json!({
                    "data": {
                        "answers": {
                            "f_title": "DB Upgrade",
                            "f_start": "2026-06-01T01:00:00Z",
                            "f_end": "2026-06-01T02:00:00Z",
                            "f_details": "Minor version patch"
                        }
                    }
                }),
                captcha_token: None,
                settings: sec,
                verified_email: Some("reporter@acme.test"),
                status_page_id: None,
            },
        )
        .await?;

        let captured = spy.created_tables.lock().clone();
        let tables: Vec<&str> = captured.iter().map(|(t, _)| t.as_str()).collect();
        for expected in [
            "Incident",
            "IncidentInternalNote",
            "Alert",
            "AlertInternalNote",
            "ScheduledMaintenance",
            "ScheduledMaintenanceInternalNote",
        ] {
            assert!(
                tables.contains(&expected),
                "expected PgService::create_with hook to execute for {expected}, saw {tables:?}"
            );
        }
        let inc_misc = captured
            .iter()
            .find(|(t, _)| t == "Incident")
            .map(|(_, m)| m)
            .ok_or("incident hook missing")?;
        assert_eq!(inc_misc.get("notifyOwners"), Some(&json!(true)));
        assert_eq!(
            inc_misc.get("ownerUsers"),
            Some(&json!([owner_user.to_string()]))
        );
        Ok(())
    }

    /// Regression test for `#16566` (`R3-T3-06`):
    /// - All 4 `FormFollowUpRecordAPI` routes emit Node's exact `FormFollowUpRecordView` (and `{}`
    ///   when a readable PG record has no `FormSubmission`).
    /// - Staff replies write private internal notes via caller `PgService` and email followers.
    /// - Staff invites enforce limits/dedup and email invited followers.
    /// - Public visitor replies write private internal notes and store/attach reply files.
    #[tokio::test]
    async fn staff_and_public_follow_up_contract_notes_emails_and_attachments_pg() -> TestResult {
        let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let (project, staff_user, inc_sev, inc_state, _alert_sev, _alert_state, _sm_state) =
            seed_form_test_project(&pool).await?;

        let sent_emails = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let mail = Arc::new(MailService::new(
            Arc::new(MockEmailStore),
            Arc::new(MockTransports {
                fail: false,
                sent: Arc::clone(&sent_emails),
            }),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://oneuptime.com/admin".to_string(),
        ));
        let note_spy = Arc::new(SpyCreateHooks::default());
        let mut hooks = PgHookRegistry::new();
        hooks.register(
            "IncidentInternalNote",
            Arc::clone(&note_spy) as Arc<dyn ModelHooks>,
        )?;
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));

        let config = PlatformConfig::default();
        let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
        let mut state = PlatformDomainState::for_server(
            config,
            store,
            Arc::new(InMemoryRateLimitStore::new()),
            Arc::new(LocalCacheBackend::new(64)),
            ModelEventEmitters::recording(),
            &EnvSource::default(),
        )
        .with_hooked_service(pg_service);
        state.mail_service = Some(mail);
        let state = Arc::new(state);

        // Seed a non-form Incident to verify GET returns `{}` (empty object, 200 OK).
        let plain_inc = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Manual Inc', $3, $4, $5, NOW(), NOW(), NOW())"#,
        )
        .bind(plain_inc)
        .bind(project)
        .bind(format!("inc-{}", plain_inc.simple()))
        .bind(inc_state)
        .bind(inc_sev)
        .execute(&pool)
        .await?;

        // Seed a Form with follow-ups enabled and submit it to create an Incident + follower.
        let form_id = Uuid::new_v4();
        let share_key = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "version", "projectId", "name", "shareKey", "targetType", "isEnabled", "enableFollowUps", "fields", "targetSettings", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Bug Intake', $3, 'Incident', true, true, $4, $5, NOW(), NOW())"#,
        )
        .bind(form_id)
        .bind(project)
        .bind(share_key)
        .bind(json!([
            { "id": "f_title", "source": "TargetField", "label": "Title", "targetField": "title", "isRequired": true },
            { "id": "f_email", "source": "Submitter", "label": "Email", "submitterField": "Email", "isRequired": true }
        ]))
        .bind(json!({ "incidentSeverityId": inc_sev.to_string() }))
        .execute(&pool)
        .await?;
        let form = state
            .store
            .get_form(&form_id.to_string())
            .await?
            .ok_or("form missing")?;
        let anon_hdrs = anonymous_request_headers(Arc::clone(&state)).await?;
        let sub_json = submit_structured_form(
            &state,
            &form,
            StructuredFormSubmissionInput {
                headers: &anon_hdrs,
                payload: &json!({
                    "data": { "answers": { "f_title": "Login fails", "f_email": "customer@acme.test" } }
                }),
                captcha_token: None,
                settings: FormSecuritySettings {
                    enable_follow_ups: true,
                    ..FormSecuritySettings::default()
                },
                verified_email: None,
                status_page_id: None,
            },
        )
        .await?
        .0;
        let inc_uuid: Uuid = sqlx::query_scalar(
            r#"SELECT "incidentId" FROM "FormSubmission" WHERE "formId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(form_id)
        .fetch_one(&pool)
        .await?;
        let inc_id = inc_uuid.to_string();
        let credential = sub_json["followUp"]["credential"]
            .as_str()
            .ok_or("credential missing")?
            .to_string();

        // Build authenticated staff router.
        let resolver = Arc::new(InMemoryAuthResolver::default());
        let pid = project.to_string();
        let uid = staff_user.to_string();
        resolver.add_project(ProjectAuthState {
            project_id: pid.clone(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_tenant_permissions(
            &uid,
            &pid,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: uid.clone(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let bearer = format!("Bearer {token}");
        let router = crate::build_router(
            Arc::clone(&state),
            PlatformAuth::new(Arc::clone(&resolver) as Arc<dyn AuthResolver>),
        );

        // 1. Plain Incident with no FormSubmission returns 200 `{}`.
        let plain_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/api/form-follow-up/Incident/{plain_inc}"))
                    .header("authorization", &bearer)
                    .header("tenantid", &pid)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(plain_resp.status(), StatusCode::OK);
        let plain_val: Value =
            serde_json::from_slice(&plain_resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(plain_val, json!({}));

        // 2. Staff adds a follower -> returns FormFollowUpRecordView + sends invite email.
        sent_emails.lock().clear();
        let add_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/api/form-follow-up/Incident/{inc_id}/people"))
                    .header("authorization", &bearer)
                    .header("tenantid", &pid)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "email": "teammate@acme.test", "name": "Teammate" }).to_string(),
                    ))?,
            )
            .await?;
        assert_eq!(add_resp.status(), StatusCode::OK);
        let add_view: Value =
            serde_json::from_slice(&add_resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(add_view["formName"], "Bug Intake");
        assert_eq!(add_view["isFollowUpOn"], true);
        assert_eq!(add_view["canReply"], true);
        assert_eq!(add_view["people"].as_array().map(Vec::len), Some(2));
        let teammate_id = add_view["people"]
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p["email"] == "teammate@acme.test")
                    .and_then(|p| p["id"].as_str())
            })
            .ok_or("teammate missing from people")?
            .to_string();
        assert!(
            sent_emails
                .lock()
                .iter()
                .any(|(to, subj)| to == "teammate@acme.test" && subj.contains("added")),
            "expected invite email to teammate@acme.test, got {:?}",
            sent_emails.lock()
        );

        // 3. Staff replies -> writes private internal note + emails BOTH followers + returns view.
        sent_emails.lock().clear();
        let notes_before = note_spy.created_tables.lock().len();
        let reply_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/api/form-follow-up/Incident/{inc_id}/reply"))
                    .header("authorization", &bearer)
                    .header("tenantid", &pid)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "message": "Investigating now" }).to_string(),
                    ))?,
            )
            .await?;
        assert_eq!(reply_resp.status(), StatusCode::OK);
        let reply_view: Value =
            serde_json::from_slice(&reply_resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(reply_view["messages"][0]["author"], "Team");
        assert_eq!(reply_view["messages"][0]["authorName"], "Staff Alice");
        assert_eq!(reply_view["messages"][0]["text"], "Investigating now");
        assert_eq!(note_spy.created_tables.lock().len(), notes_before + 1);
        let reply_recipients: Vec<String> = sent_emails
            .lock()
            .iter()
            .map(|(to, _)| to.clone())
            .collect();
        assert!(reply_recipients.iter().any(|r| r == "customer@acme.test"));
        assert!(reply_recipients.iter().any(|r| r == "teammate@acme.test"));

        // 4. Public visitor replies WITH file attachment -> writes internal note + stores File +
        //    links IncidentInternalNoteFile + surfaces file in staff view!
        let encoded_file = BASE64_STD.encode(b"stack trace line 1");
        let _pub_reply = handle_public_follow_up_reply(
            &state,
            &form,
            &HeaderMap::new(),
            &json!({
                "access": { "credential": credential },
                "answers": {
                    "message": "Attached logs",
                    "files": [{
                        "name": "error.log",
                        "fileType": "text/plain",
                        "data": encoded_file
                    }]
                }
            }),
            FormPage::Own,
        )
        .await?;
        assert_eq!(note_spy.created_tables.lock().len(), notes_before + 2);
        let attached_count: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "IncidentInternalNoteFile""#)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            attached_count, 1,
            "visitor reply file must be attached to IncidentInternalNote"
        );

        // Staff GET view now surfaces both messages including the visitor's attached file.
        let final_get = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/api/form-follow-up/Incident/{inc_id}"))
                    .header("authorization", &bearer)
                    .header("tenantid", &pid)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(final_get.status(), StatusCode::OK);
        let final_view: Value =
            serde_json::from_slice(&final_get.into_body().collect().await?.to_bytes())?;
        assert_eq!(final_view["messages"].as_array().map(Vec::len), Some(2));
        assert_eq!(final_view["messages"][1]["author"], "Requester");
        assert_eq!(final_view["messages"][1]["text"], "Attached logs");
        assert_eq!(final_view["messages"][1]["files"][0]["name"], "error.log");

        // 5. Staff removes follower -> returns updated view without removed follower.
        let rem_resp = router
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!(
                        "/api/form-follow-up/Incident/{inc_id}/people/{teammate_id}/remove"
                    ))
                    .header("authorization", &bearer)
                    .header("tenantid", &pid)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(rem_resp.status(), StatusCode::OK);
        let rem_view: Value =
            serde_json::from_slice(&rem_resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(rem_view["people"].as_array().map(Vec::len), Some(1));

        Ok(())
    }

    #[tokio::test]
    async fn a4_t3_01_02_public_follow_up_wire_contracts_state_changes_deep_links_and_guards(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let form_id = Uuid::new_v4();
        let sp_id = Uuid::new_v4();
        let state_open_id = Uuid::new_v4();
        let state_resolved_id = Uuid::new_v4();
        let sev_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'A4 Forms Proj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("a4-forms-{pid}"))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncidentState" (
                   "_id", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isResolvedState", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $3, 'Investigating', $4, '#f59e0b', 1, TRUE, FALSE, NOW(), NOW(), 1),
                   ($2, $3, 'Resolved', $5, '#10b981', 2, FALSE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(state_open_id)
        .bind(state_resolved_id)
        .bind(pid)
        .bind(format!("inv-{state_open_id}"))
        .bind(format!("res-{state_resolved_id}"))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" (
                   "_id", "projectId", "name", "slug", "color", "order",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Sev1', $3, '#ef4444', 1, NOW(), NOW(), 1)"#,
        )
        .bind(sev_id)
        .bind(pid)
        .bind(format!("sev-{sev_id}"))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPage" (
                   "_id", "projectId", "name", "slug", "isPublicStatusPage",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Acme Status', $3, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(sp_id)
        .bind(pid)
        .bind(format!("sp-{sp_id}"))
        .execute(&pool)
        .await?;

        let logo_file_id = Uuid::new_v4();
        let fav_file_id = Uuid::new_v4();
        let png_bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 1];
        for (fid, name) in [(logo_file_id, "logo.png"), (fav_file_id, "fav.png")] {
            sqlx::query(
                r#"INSERT INTO "File" (
                       "_id", "projectId", "name", "slug", "fileType", "file",
                       "isPublic", "createdAt", "updatedAt", "version"
                   ) VALUES ($1, $2, $3, $4, 'image/png', $5, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(fid)
            .bind(pid)
            .bind(name)
            .bind(format!("{name}-{fid}"))
            .bind(&png_bytes)
            .execute(&pool)
            .await?;
        }

        let field_title_id = Uuid::new_v4().to_string();
        let field_email_id = Uuid::new_v4().to_string();
        let fields_json = json!([
            {
                "id": field_title_id,
                "source": "TargetField",
                "label": "Issue Summary",
                "type": "ShortText",
                "isRequired": true,
                "targetField": "title"
            },
            {
                "id": field_email_id,
                "source": "Submitter",
                "label": "Your Email",
                "type": "Email",
                "isRequired": true,
                "submitterField": "Email"
            }
        ]);

        sqlx::query(
            r#"INSERT INTO "Form" (
                   "_id", "projectId", "name", "shareKey", "fields", "targetSettings",
                   "targetType", "isEnabled", "requireSignIn", "enableFollowUps",
                   "allowSignedInVisitorsToSeeAllRequests",
                   "logoFileId", "logoAltText", "faviconFileId",
                   "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, 'Support Portal', $3, $4, $5,
                   'Incident', TRUE, TRUE, TRUE, TRUE,
                   $6, 'Acme Logo', $7,
                   NOW(), NOW(), 1
               )"#,
        )
        .bind(form_id)
        .bind(pid)
        .bind(Uuid::new_v4())
        .bind(&fields_json)
        .bind(json!({ "incidentSeverityId": sev_id.to_string() }))
        .bind(logo_file_id)
        .bind(fav_file_id)
        .execute(&pool)
        .await?;

        sqlx::query(r#"INSERT INTO "StatusPageForm" ("statusPageId", "formId") VALUES ($1, $2)"#)
            .bind(sp_id)
            .bind(form_id)
            .execute(&pool)
            .await?;

        #[derive(Debug)]
        struct CapturingMailTransport(Arc<Mutex<Vec<(String, String, String)>>>);
        #[async_trait]
        impl MailTransport for CapturingMailTransport {
            fn provider_name(&self) -> &'static str {
                "CapturingMock"
            }
            async fn send_mail(
                &self,
                message: &EmailMessage,
            ) -> Result<Option<String>, EmailError> {
                self.0.lock().push((
                    message.to.clone(),
                    message.subject.clone(),
                    message.html.clone(),
                ));
                Ok(Some("cap-1".into()))
            }
        }
        #[derive(Debug)]
        struct CapturingMailTransports(Arc<Mutex<Vec<(String, String, String)>>>);
        #[async_trait]
        impl MailTransports for CapturingMailTransports {
            async fn transport(
                &self,
                _server: &EmailServer,
                _timeout: Option<Duration>,
            ) -> Result<Box<dyn MailTransport>, EmailSendError> {
                Ok(Box::new(CapturingMailTransport(Arc::clone(&self.0))))
            }
            fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
                Box::new(CapturingMailTransport(Arc::clone(&self.0)))
            }
        }

        let captured_mail: Arc<Mutex<Vec<(String, String, String)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let mail_service = Arc::new(MailService::new(
            Arc::new(MockEmailStore),
            Arc::new(CapturingMailTransports(Arc::clone(&captured_mail))),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://admin.acme.test".into(),
        ));

        let cfg = PlatformConfig {
            http_protocol: "https".into(),
            host: "app.acme.test".into(),
            is_billing_enabled: false,
            ..PlatformConfig::default()
        };
        let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
        let base_state = PlatformDomainState::in_memory();
        let mut state_val = PlatformDomainState::with_components(
            cfg,
            pg_store,
            base_state.data_source_executor.clone(),
            base_state.oauth_provider.clone(),
            base_state.health_probe.clone(),
        );
        state_val.mail_service = Some(mail_service);
        state_val.form_rate_limit = FormRateLimit::new(
            Arc::new(InMemoryRateLimitStore::new()),
            FormRateLimitConfig {
                submit_per_form_limit: 3,
                ..FormRateLimitConfig::default()
            },
        );
        let state = Arc::new(state_val);

        let form = state
            .store
            .get_form(&form_id.to_string())
            .await?
            .ok_or("form not found")?;
        let settings = state.store.get_form_security_settings(&form.id).await?;
        let headers = anonymous_request_headers(Arc::clone(&state)).await?;

        // Submit through the status page so statusPageId is recorded & deep link is emailed!
        let page_alice = FormPage::StatusPage {
            id: &sp_id.to_string(),
            reader: Some("alice@acme.test"),
        };
        let Json(sub_resp) = submit_form_core(
            &state,
            &form,
            &headers,
            &json!({
                "data": {
                    "answers": {
                        field_title_id: "Checkout broken",
                        field_email_id: "alice@acme.test"
                    }
                }
            }),
            page_alice,
        )
        .await?;
        let sub_id = sub_resp["followUp"]["submissionId"]
            .as_str()
            .ok_or("missing submissionId")?
            .to_string();
        let inc_id: Uuid =
            sqlx::query_scalar(r#"SELECT "incidentId" FROM "FormSubmission" WHERE "_id" = $1"#)
                .bind(Uuid::parse_str(&sub_id)?)
                .fetch_one(&pool)
                .await?;

        // Verify initial FormFollowUpStarted email links to `{statusPageUrl}/requests?formId=...&request=...`.
        let unescape_html = |html: &str| html.replace("&#x3D;", "=").replace("&amp;", "&");
        {
            let mails = captured_mail.lock();
            assert_eq!(mails.len(), 1);
            let body = unescape_html(&mails[0].2);
            assert!(
                body.contains(&format!("/status-page/{sp_id}/requests?formId={form_id}")),
                "expected status page requests deep link in email: {body}"
            );
            assert!(body.contains(&format!("request={sub_id}")));
        }

        // Clear Alice's accessToken to prove A4-T3-02(d): require_sign_in followers without
        // accessToken are NEVER skipped!
        sqlx::query(
            r#"UPDATE "FormSubmissionFollower" SET "accessToken" = NULL WHERE "formSubmissionId" = $1"#,
        )
        .bind(Uuid::parse_str(&sub_id)?)
        .execute(&pool)
        .await?;

        // submit_form_core already inserted the initial creation IncidentStateTimeline row;
        // add one subsequent transition to Resolved so stateChanges returns exactly [Resolved]!
        let t_resolved = state.config.now() + chrono::Duration::minutes(2);
        sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline" (
                   "_id", "projectId", "incidentId", "incidentStateId", "startsAt",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, $5, $5, $5, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(inc_id)
        .bind(state_resolved_id)
        .bind(t_resolved)
        .execute(&pool)
        .await?;
        sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $1 WHERE "_id" = $2"#)
            .bind(state_resolved_id)
            .bind(inc_id)
            .execute(&pool)
            .await?;

        // A4-T3-02(a)+(b)+(d): notify_form_followers_of_state_change sends FormFollowUpStateChanged.hbs
        // with status-page deep link even though Alice's accessToken is NULL!
        let emailed = notify_form_followers_of_state_change(
            &state,
            FormFollowUpStateChangeInput {
                project_id: pid.to_string(),
                record_type: "Incident".into(),
                record_id: inc_id.to_string(),
                state_id: state_resolved_id.to_string(),
            },
        )
        .await?;
        assert_eq!(emailed, 1);
        {
            let mails = captured_mail.lock();
            let last = mails.last().ok_or("state change email")?;
            let body = unescape_html(&last.2);
            assert_eq!(last.0, "alice@acme.test");
            assert!(last.1.contains("Resolved"));
            assert!(body.contains("Resolved"));
            assert!(body.contains(&format!("/status-page/{sp_id}/requests?formId={form_id}")));
        }

        // Bob replies with Markdown (consumes slot 2 of 3) -> emails Alice (even with NULL token!)
        // with rendered HTML (`<strong>urgent</strong>`) instead of escaped raw text.
        let page_bob = FormPage::StatusPage {
            id: &sp_id.to_string(),
            reader: Some("bob@acme.test"),
        };
        let Json(replied) = handle_public_follow_up_reply(
            &state,
            &form,
            &HeaderMap::new(),
            &json!({
                "access": { "submissionId": sub_id },
                "answers": { "message": "Please check **urgent** fix" }
            }),
            page_bob,
        )
        .await?;
        {
            let mails = captured_mail.lock();
            let last = mails.last().ok_or("reply email")?;
            assert_eq!(last.0, "alice@acme.test");
            assert!(
                last.2.contains("<strong>urgent</strong>"),
                "expected Markdown rendered to HTML: {}",
                last.2
            );
        }

        // Verify A4-T3-01 complete PublicFormRequest wire schema!
        assert_eq!(replied["submissionId"], json!(sub_id));
        assert_eq!(replied["formName"], json!("Support Portal"));
        assert_eq!(replied["title"], json!("Checkout broken"));
        assert_eq!(replied["logo"]["type"], json!("image/png"));
        assert!(replied["logo"]["data"]
            .as_str()
            .is_some_and(|d| !d.is_empty()));
        assert_eq!(replied["logoAltText"], json!("Acme Logo"));
        assert_eq!(replied["favicon"]["type"], json!("image/png"));
        assert!(replied["favicon"]["data"]
            .as_str()
            .is_some_and(|d| !d.is_empty()));
        assert!(replied["reference"].as_str().is_some_and(|r| !r.is_empty()));
        assert_eq!(replied["state"]["name"], json!("Resolved"));
        assert_eq!(replied["state"]["list"], json!("IncidentState"));
        assert_eq!(replied["state"]["color"], json!("#10b981"));
        assert_eq!(replied["state"]["isClosed"], json!(true));
        assert_eq!(replied["canAddPeople"], json!(true));
        assert_eq!(replied["signedInAs"], json!("bob@acme.test"));
        assert_eq!(replied["you"]["email"], json!("bob@acme.test"));
        assert_eq!(replied["you"]["isYou"], json!(true));
        // Answers are Array<{ label, value }>
        let answers_arr = replied["answers"].as_array().ok_or("answers array")?;
        assert!(answers_arr
            .iter()
            .any(|a| a["label"] == "Issue Summary" && a["value"] == "Checkout broken"));
        // Messages use `"text"` (NOT `"message"`) and `isYou`
        let msgs = replied["messages"].as_array().ok_or("messages array")?;
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["text"], json!("Please check **urgent** fix"));
        assert!(msgs[0].get("message").is_none());
        assert_eq!(msgs[0]["isYou"], json!(true));
        // State changes exclude creation state and include Resolved move
        let changes = replied["stateChanges"].as_array().ok_or("stateChanges")?;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["name"], json!("Resolved"));
        assert_eq!(changes[0]["list"], json!("IncidentState"));
        // People carry isYou
        let people = replied["people"].as_array().ok_or("people")?;
        assert_eq!(people.len(), 2);
        assert!(people
            .iter()
            .any(|p| p["email"] == "bob@acme.test" && p["isYou"] == json!(true)));
        assert!(people
            .iter()
            .any(|p| p["email"] == "alice@acme.test" && p["isYou"] == json!(false)));

        // Verify A4-T3-01 complete PublicFormMyRequests wire schema via both
        // requests_of_visitor and handle_public_follow_up_mine!
        let mine_items = requests_of_visitor(&state, &form, settings, "alice@acme.test").await?;
        assert_eq!(mine_items.len(), 1);
        let item = &mine_items[0].1;
        assert_eq!(item["submissionId"], json!(sub_id));
        assert_eq!(item["title"], json!("Checkout broken"));
        assert_eq!(item["state"]["name"], json!("Resolved"));
        assert!(item["reference"].as_str().is_some());
        assert_eq!(item["isFollowing"], json!(true));

        let alice_user_id = Uuid::new_v4();
        let alice_session_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "FormPrivateUser" ("_id", "projectId", "formId", "email", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'alice@acme.test', NOW(), NOW(), 1)"#,
        )
        .bind(alice_user_id)
        .bind(pid)
        .bind(form_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "FormPrivateUserSession" (
                   "_id", "projectId", "formId", "formPrivateUserId",
                   "refreshToken", "refreshTokenExpiresAt", "isRevoked",
                   "additionalInfo", "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, $3, $4, $5, NOW() + INTERVAL '1 hour', FALSE,
                   '{}'::jsonb, NOW(), NOW(), 1
               )"#,
        )
        .bind(alice_session_id)
        .bind(pid)
        .bind(form_id)
        .bind(alice_user_id)
        .bind(format!("rt-{}", alice_session_id.simple()))
        .execute(&pool)
        .await?;
        let alice_jwt = ou_crypto::sign_hs256_jwt(
            &json!({
                "purpose": FORM_PRIVATE_USER_SESSION_PURPOSE,
                "formId": form_id.to_string(),
                "userId": alice_user_id.to_string(),
                "sessionId": alice_session_id.to_string(),
                "exp": (chrono::Utc::now() + chrono::Duration::hours(1)).timestamp()
            }),
            &state.config.token_signing_key,
        )
        .map_err(|e| format!("jwt sign: {e}"))?;
        let mut alice_headers = HeaderMap::new();
        alice_headers.insert(
            axum::http::header::COOKIE,
            axum::http::HeaderValue::from_str(&format!(
                "{}={alice_jwt}",
                form_private_user_cookie_name(&form.id)
            ))?,
        );
        let Json(mine_resp) = handle_public_follow_up_mine(&state, &form, &alice_headers).await?;
        assert_eq!(mine_resp["formName"], json!("Support Portal"));
        assert_eq!(mine_resp["showsAllRequests"], json!(true));
        assert_eq!(mine_resp["signedInAs"], json!("alice@acme.test"));
        assert_eq!(mine_resp["logo"]["type"], json!("image/png"));
        assert!(mine_resp["logo"]["data"]
            .as_str()
            .is_some_and(|d| !d.is_empty()));
        assert_eq!(mine_resp["logoAltText"], json!("Acme Logo"));
        assert_eq!(mine_resp["favicon"]["type"], json!("image/png"));
        assert!(mine_resp["favicon"]["data"]
            .as_str()
            .is_some_and(|d| !d.is_empty()));
        let mine_arr = mine_resp["requests"].as_array().ok_or("mine requests")?;
        assert_eq!(mine_arr.len(), 1);
        assert_eq!(mine_arr[0]["title"], json!("Checkout broken"));
        assert_eq!(mine_arr[0]["state"]["name"], json!("Resolved"));

        // Add person consumes slot 3 of 3; 4th action hits per-form hourly rate limit (429)!
        let _ = handle_public_follow_up_add_person(
            &state,
            &form,
            &headers,
            &json!({ "access": { "submissionId": sub_id }, "email": "carol@acme.test" }),
            page_alice,
        )
        .await?;
        let limited = handle_public_follow_up_add_person(
            &state,
            &form,
            &headers,
            &json!({ "access": { "submissionId": sub_id }, "email": "dave@acme.test" }),
            page_alice,
        )
        .await;
        assert!(
            matches!(limited, Err(PlatformError::TooManyRequests { .. })),
            "4th action must hit per-form hourly submission ceiling: {limited:?}"
        );

        // Soft-delete target incident -> reply returns FORM_FOLLOW_UP_RECORD_GONE_MESSAGE!
        sqlx::query(r#"UPDATE "Incident" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(inc_id)
            .execute(&pool)
            .await?;
        let gone = handle_public_follow_up_reply(
            &state,
            &form,
            &HeaderMap::new(),
            &json!({
                "access": { "submissionId": sub_id },
                "answers": { "message": "After delete" }
            }),
            page_alice,
        )
        .await;
        assert!(
            matches!(gone, Err(PlatformError::BadData(ref msg)) if msg == FORM_FOLLOW_UP_RECORD_GONE_MESSAGE),
            "deleted target must return FORM_FOLLOW_UP_RECORD_GONE_MESSAGE: {gone:?}"
        );

        Ok(())
    }
}
