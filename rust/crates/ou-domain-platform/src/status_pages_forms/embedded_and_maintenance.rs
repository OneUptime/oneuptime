use super::*;
use crate::public_form::{
    build_public_form, pg_load_form_build_inputs, FORM_SUBMISSION_BODY_MESSAGE,
};
use crate::state::{
    ActiveFormPrivateUserSession, AttachmentOwner, FormRecord, FormSecuritySettings,
    PlatformConfig, PlatformDomainState,
};
use crate::{ip_allowlist_allows, PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_base_api::extract_cookie_value;
use ou_crypto::{timing_safe_equal, verify_hs256_jwt};
use ou_http_kit::request_host::request_host;
use ou_security::{FormRateLimit, FormRateLimitBucket, RateLimitDecision, SameOriginRequest};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Embedded Forms on Status Page Handlers
// ============================================================================

/// One of a status page's forms, open on that page to a visitor who may read the page.
pub(super) struct EmbeddedForm {
    pub(super) form: FormRecord,
    pub(super) status_page_id: String,
    /// The address of the private user signed in to the page, when one is.
    pub(super) reader: Option<String>,
}

impl EmbeddedForm {
    pub(super) fn page(&self) -> FormPage<'_> {
        FormPage::StatusPage {
            id: &self.status_page_id,
            reader: self.reader.as_deref(),
        }
    }
}

/// The forms a status page shows its visitor, and the visitor's own requests on them
/// (`StatusPageForms.listFormsAndRequests`): those of the page's project, open to the visitor's
/// address, and - where one asks for a sign-in - only to the page's signed in private users. One
/// that takes no more submissions is not among the forms, but the requests it took are listed.
pub(super) async fn status_page_list_forms(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    guard_embedded_form_same_origin(&state, &headers)?;
    let no_form = FormRateLimit::resolve_form_key(None);
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &no_form).await?;
    let page = resolve_visitor_readable_status_page(&state, &headers, &status_page_id).await?;
    guard_from_other_status_pages(&state, &headers, Some(&page.id)).await?;
    let reader = signed_in_status_page_reader(&state, &headers, &page.id).await?;
    let reader = parse_follow_up_email(reader.as_deref());
    let mut forms = Vec::new();
    let mut requests: Vec<(DateTime<Utc>, Value)> = Vec::new();
    let mut includes_shared_requests = false;
    let mut has_older_requests = false;
    for form_id in &page.embedded_form_ids {
        let Some(form) = state.store.get_form(form_id).await? else {
            continue;
        };
        if !is_form_open(&state.config, &form, FormUse::FollowUp)
            || !form.project_id.eq_ignore_ascii_case(&page.project_id)
            || (form.require_sign_in && reader.is_none())
            || !ip_allowlist_allows(&form.ip_allowlist, headers.client_ip())
        {
            continue;
        }
        let settings = state.store.get_form_security_settings(&form.id).await?;
        let name = form.title.trim();
        if form.is_enabled {
            let mut summary = Map::from_iter([
                ("formId".to_string(), json!(form.id)),
                ("name".to_string(), json!(name)),
                (
                    "enableFollowUps".to_string(),
                    json!(settings.enable_follow_ups),
                ),
                (
                    "allowSignedInVisitorsToSeeAllRequests".to_string(),
                    json!(settings.allow_signed_in_visitors_to_see_all_requests),
                ),
                ("requireSignIn".to_string(), json!(form.require_sign_in)),
            ]);
            let description = form.description.trim();
            if !description.is_empty() {
                summary.insert("description".to_string(), json!(description));
            }
            forms.push(Value::Object(summary));
        }
        if let Some(reader) = reader.as_deref().filter(|_| settings.enable_follow_ups) {
            includes_shared_requests |= settings.allow_signed_in_visitors_to_see_all_requests;
            let of_form = requests_of_visitor(&state, &form, settings, reader).await?;
            has_older_requests |= of_form.has_older;
            for (last_activity, mut request) in of_form.requests {
                request.insert("formId".to_string(), json!(form.id));
                request.insert("formName".to_string(), json!(name));
                requests.push((last_activity, Value::Object(request)));
            }
        }
    }
    requests.sort_by_key(|request| std::cmp::Reverse(request.0));
    let requests: Vec<Value> = requests.into_iter().map(|(_, request)| request).collect();
    let mut answer = Map::from_iter([
        ("forms".to_string(), Value::Array(forms)),
        ("requests".to_string(), Value::Array(requests)),
    ]);
    if let Some(reader) = reader {
        answer.insert("signedInAs".to_string(), Value::String(reader));
    }
    if includes_shared_requests {
        answer.insert("includesSharedRequests".to_string(), Value::Bool(true));
    }
    if has_older_requests {
        answer.insert("hasOlderRequests".to_string(), Value::Bool(true));
    }
    Ok(no_cache_json_response(Value::Object(answer)))
}

/// A form of a status page its visitor may read (`StatusPageForms.resolveAttachedForm`): open
/// for `wanted`, of the page's project, and open to the visitor as the form's own page would be -
/// to their address, and where the form asks for a sign-in, to the page's signed in private users.
pub(super) async fn resolve_embedded_form(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    status_page_id: &str,
    form_id: &str,
    wanted: FormUse,
) -> Result<EmbeddedForm, PlatformError> {
    let page = resolve_visitor_readable_status_page(state, headers, status_page_id).await?;
    guard_from_other_status_pages(state, headers, Some(&page.id)).await?;
    let reader = signed_in_status_page_reader(state, headers, &page.id).await?;
    let attached = page
        .embedded_form_ids
        .iter()
        .find(|id| id.eq_ignore_ascii_case(form_id));
    let form = match attached {
        Some(id) => state.store.get_form(id).await?,
        None => None,
    }
    .filter(|form| {
        is_form_open(&state.config, form, wanted)
            && form.project_id.eq_ignore_ascii_case(&page.project_id)
    })
    .ok_or_else(|| PlatformError::NotFound(FORM_NOT_AVAILABLE.to_string()))?;
    let reader = parse_follow_up_email(reader.as_deref());
    if form.require_sign_in && reader.is_none() {
        return Err(PlatformError::NotAuthenticated(
            FORM_SIGN_IN_REQUIRED_MESSAGE.to_string(),
        ));
    }
    check_form_ip_allowlist(&form, headers)?;
    Ok(EmbeddedForm {
        form,
        status_page_id: page.id,
        reader,
    })
}

/// A form shown on a status page answers only that page's script: of the page at the
/// installation's own address, or on the domain the request itself was sent to. Whose domain that
/// is, [`guard_from_other_status_pages`] asks once the page is read.
fn guard_embedded_form_same_origin(
    state: &PlatformDomainState,
    headers: &HeaderMap,
) -> Result<(), PlatformError> {
    if guard_form_same_origin(state, headers, None).is_ok() {
        return Ok(());
    }
    guard_form_same_origin(state, headers, Some(&extract_host_without_port(headers)))
}

/// Refuses what was sent to the domain of a status page that is not `own`. Its script, which its own
/// project writes, is another website's to the forms of every other page, and to a form's own link.
/// At the installation's own address no page's script is served.
async fn guard_from_other_status_pages(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    own: Option<&str>,
) -> Result<(), PlatformError> {
    let host =
        request_host(headers).filter(|host| !is_primary_status_page_host(host, &state.config.host));
    let shown_there = match host {
        Some(host) => state.store.find_status_page(&host).await?,
        None => None,
    };
    if shown_there.is_some_and(|page| !own.is_some_and(|own| own.eq_ignore_ascii_case(&page.id))) {
        return Err(PlatformError::Forbidden(
            "This form can only be used from its own page.".to_string(),
        ));
    }
    Ok(())
}

/// Counts a request to a status page's form under that form, as on the form's own page
/// (`FormRateLimitFormSource.FormId`).
pub(super) async fn limit_embedded_form(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    bucket: FormRateLimitBucket,
    form_id: &str,
) -> Result<(), PlatformError> {
    let form_key = FormRateLimit::resolve_form_key(Some(form_id));
    enforce_form_rate_limit(state, headers, bucket, &form_key).await
}

/// The JSON a status page's form is sent.
pub(super) fn embedded_form_payload(
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<Value, PlatformError> {
    require_json_content_type(headers)?;
    serde_json::from_slice(body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))
}

pub(super) async fn status_page_get_form(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    guard_embedded_form_same_origin(&state, &headers)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Read, &form_id).await?;
    let embedded = resolve_embedded_form(
        &state,
        &headers,
        &status_page_id,
        &form_id,
        FormUse::Submission,
    )
    .await?;
    let inputs = pg_load_form_build_inputs(state.store.pg_pool(), &embedded.form, None).await?;
    let built = build_public_form(&embedded.form, &inputs, state.config.captcha.is_enabled());
    Ok(no_cache_json_response(built.public_json))
}

pub(super) async fn status_page_submit_form(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_embedded_form_same_origin(&state, &headers)?;
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Submit, &form_id).await?;
    let embedded = resolve_embedded_form(
        &state,
        &headers,
        &status_page_id,
        &form_id,
        FormUse::Submission,
    )
    .await?;
    submit_form_core(&state, &embedded.form, &headers, &payload, embedded.page()).await
}

pub(super) async fn status_page_form_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_embedded_form_same_origin(&state, &headers)?;
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Read, &form_id).await?;
    let embedded = resolve_embedded_form(
        &state,
        &headers,
        &status_page_id,
        &form_id,
        FormUse::FollowUp,
    )
    .await?;
    handle_public_follow_up_get(&state, &embedded.form, &headers, &payload, embedded.page()).await
}

pub(super) async fn status_page_form_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_embedded_form_same_origin(&state, &headers)?;
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Submit, &form_id).await?;
    let embedded = resolve_embedded_form(
        &state,
        &headers,
        &status_page_id,
        &form_id,
        FormUse::FollowUp,
    )
    .await?;
    handle_public_follow_up_reply(&state, &embedded.form, &headers, &payload, embedded.page()).await
}

pub(super) async fn status_page_form_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_embedded_form_same_origin(&state, &headers)?;
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Submit, &form_id).await?;
    let embedded = resolve_embedded_form(
        &state,
        &headers,
        &status_page_id,
        &form_id,
        FormUse::FollowUp,
    )
    .await?;
    handle_public_follow_up_add_person(&state, &embedded.form, &headers, &payload, embedded.page())
        .await
}

pub(super) async fn status_page_form_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_embedded_form_same_origin(&state, &headers)?;
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Submit, &form_id).await?;
    let embedded = resolve_embedded_form(
        &state,
        &headers,
        &status_page_id,
        &form_id,
        FormUse::FollowUp,
    )
    .await?;
    handle_public_follow_up_stop(&state, &embedded.form, &headers, &payload, embedded.page()).await
}

// ============================================================================
// Scheduled Maintenance Handlers
// ============================================================================

pub(super) async fn maintenance_public_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(ids): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    record_attachment(
        &state,
        &headers,
        ids,
        AttachmentOwner::ScheduledMaintenancePublicNote,
        "ScheduledMaintenancePublicNote",
    )
    .await
}

pub(super) async fn maintenance_internal_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(ids): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    record_attachment(
        &state,
        &headers,
        ids,
        AttachmentOwner::ScheduledMaintenanceInternalNote,
        "ScheduledMaintenanceInternalNote",
    )
    .await
}

// ============================================================================
// FormAPI (Public Share-Key & Custom-Domain) + FormFollowUpRecordAPI
// ============================================================================

pub(super) fn extract_host_without_port(headers: &HeaderMap) -> String {
    let raw = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    raw.split(':').next().unwrap_or(raw).trim().to_string()
}

pub(super) fn guard_form_same_origin(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    custom_domain_host: Option<&str>,
) -> Result<(), PlatformError> {
    let foreign = match custom_domain_host {
        Some(host) => SameOriginRequest::is_foreign_page_request_to_host(headers, Some(host)),
        None => {
            let instance_origin =
                SameOriginRequest::instance_origin(&state.config.http_protocol, &state.config.host);
            SameOriginRequest::is_foreign_page_request(headers, instance_origin.as_deref())
        }
    };
    if foreign {
        return Err(PlatformError::Forbidden(
            "This form can only be used from its own page.".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn require_form_page_header(headers: &HeaderMap) -> Result<(), PlatformError> {
    if !SameOriginRequest::has_page_script_header(headers, FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE)
    {
        return Err(PlatformError::Forbidden(
            "This form can only be used from its own page.".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn require_json_content_type(headers: &HeaderMap) -> Result<(), PlatformError> {
    if !SameOriginRequest::is_json_content_type(headers) {
        return Err(PlatformError::BadData(
            FORM_SUBMISSION_BODY_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

pub(super) fn no_cache_json_response(value: Value) -> Response {
    (
        StatusCode::OK,
        [
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-store, no-cache, must-revalidate"),
            ),
            (header::PRAGMA, HeaderValue::from_static("no-cache")),
        ],
        Json(value),
    )
        .into_response()
}

pub(super) async fn enforce_form_rate_limit(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    bucket: FormRateLimitBucket,
    form_key: &str,
) -> Result<(), PlatformError> {
    // `FormRateLimit.resolveClientIp`: everyone whose address cannot be told
    // shares one bucket, "unknown".
    let ip = headers.client_ip().unwrap_or("unknown");
    match state.form_rate_limit.consume(bucket, form_key, ip).await {
        RateLimitDecision::Allowed => Ok(()),
        // FormRateLimit's words, which name no number: the limits are the
        // operator's to tune, not the caller's to pace itself against.
        RateLimitDecision::RateLimited {
            retry_after_seconds,
            ..
        } => Err(PlatformError::TooManyRequests {
            message: match bucket {
                FormRateLimitBucket::Read => "Too many requests. Please try again later.",
                FormRateLimitBucket::Submit => {
                    "Too many submissions from your network. Please wait a few minutes and try again."
                }
            }
            .to_string(),
            retry_after_secs: retry_after_seconds.max(1),
        }),
        // Reads go on uncounted; submissions, which page people, wait for
        // the counter to come back.
        RateLimitDecision::CounterUnavailable => match bucket {
            FormRateLimitBucket::Read => Ok(()),
            FormRateLimitBucket::Submit => Err(PlatformError::ServiceUnavailable {
                message:
                    "Submissions cannot be accepted right now. Please try again in a few minutes."
                        .to_string(),
                retry_after_secs: None,
            }),
        },
    }
}

pub(super) fn form_available_on_plan(config: &PlatformConfig, form: &FormRecord) -> bool {
    !config.is_billing_enabled || form.project_on_forms_plan
}

/// What a visitor opens a form for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FormUse {
    /// To read its questions, or to send it in.
    Submission,
    /// For a request it took: to read it, to answer, or to change who follows it.
    FollowUp,
}

/// Whether `form` is open to a visitor who comes for `wanted`, on a plan that has forms: to be
/// sent in, while it accepts submissions. The requests it took stay open when it takes no more, as
/// the people who follow them are still emailed about them, until its follow-ups are off too.
pub(super) fn is_form_open(config: &PlatformConfig, form: &FormRecord, wanted: FormUse) -> bool {
    let is_open = match wanted {
        FormUse::Submission => form.is_enabled,
        FormUse::FollowUp => form.is_enabled || form.enable_follow_ups,
    };
    is_open && form_available_on_plan(config, form)
}

/// The form of `share_key`'s link, when it is open for `wanted` to the visitor's address.
pub(super) async fn resolve_public_form(
    state: &PlatformDomainState,
    share_key: &str,
    headers: &RequestHeaders,
    wanted: FormUse,
) -> Result<FormRecord, PlatformError> {
    guard_from_other_status_pages(state, headers, None).await?;
    let found = state.store.find_form_by_share_key(share_key).await?;
    open_form(state, found, headers, wanted)
}

/// The form of the domain the request was sent to, when it is open for `wanted` to the visitor's
/// address.
pub(super) async fn resolve_custom_domain_form(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    wanted: FormUse,
) -> Result<FormRecord, PlatformError> {
    let host = extract_host_without_port(headers);
    let found = state.store.find_form_by_custom_domain(&host).await?;
    open_form(state, found, headers, wanted)
}

fn open_form(
    state: &PlatformDomainState,
    found: Option<FormRecord>,
    headers: &RequestHeaders,
    wanted: FormUse,
) -> Result<FormRecord, PlatformError> {
    let form = found
        .filter(|form| is_form_open(&state.config, form, wanted))
        .ok_or_else(|| PlatformError::NotFound(FORM_NOT_AVAILABLE.to_string()))?;
    check_form_ip_allowlist(&form, headers)?;
    Ok(form)
}

pub(super) fn check_form_ip_allowlist(
    form: &FormRecord,
    headers: &RequestHeaders,
) -> Result<(), PlatformError> {
    if form.ip_allowlist.is_empty() {
        return Ok(());
    }
    if !ip_allowlist_allows(&form.ip_allowlist, headers.client_ip()) {
        return Err(PlatformError::Forbidden(
            "This form can only be opened from an allowed network.".to_string(),
        ));
    }
    Ok(())
}

/// Cookie prefix for a form private user's access token (`CookieName.FormPrivateUserToken`).
pub const FORM_PRIVATE_USER_TOKEN_COOKIE_PREFIX: &str = "form-private-user-token-";

/// JWT purpose claim for a form private user's session (`JsonWebTokenPurpose.FormPrivateUserSession`).
pub const FORM_PRIVATE_USER_SESSION_PURPOSE: &str = "form-private-user-session";

/// `FORM_SIGN_IN_REQUIRED_MESSAGE`.
pub const FORM_SIGN_IN_REQUIRED_MESSAGE: &str = "Sign in to open this form.";

/// `FORM_FOLLOW_UP_MAX_PEOPLE`: maximum followers per submission including submitter.
pub const FORM_FOLLOW_UP_MAX_PEOPLE: usize = 20;

/// `FORM_FOLLOW_UP_TOKEN_LENGTH`: 32 random bytes encoded as 64 lowercase hex characters.
pub const FORM_FOLLOW_UP_TOKEN_LENGTH: usize = 64;

/// Constant-time comparison placeholder of `FORM_FOLLOW_UP_TOKEN_LENGTH` characters.
pub(super) const FOLLOW_UP_TOKEN_PLACEHOLDER: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// `FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH`: max characters in a follow-up reply message.
pub(super) const FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH: usize = 10_000;

/// `FORM_FOLLOW_UP_EMAIL_MAX_LENGTH`: max characters in a follow-up email address.
pub(super) const FORM_FOLLOW_UP_EMAIL_MAX_LENGTH: usize = 100;

/// Cookie name holding a visitor's form private-user access token JWT.
pub fn form_private_user_cookie_name(form_id: &str) -> String {
    format!("{FORM_PRIVATE_USER_TOKEN_COOKIE_PREFIX}{form_id}")
}

/// Returns `true` when `value` is exactly 64 lowercase ASCII hex characters.
pub fn is_well_formed_hex_token_64(value: &str) -> bool {
    value.len() == FORM_FOLLOW_UP_TOKEN_LENGTH
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Constant-time token match matching Node's `FormFollowUpToken.matches`:
/// lowercases both sides, requires `/^[0-9a-f]{64}$/`, and compares against a
/// fixed-length placeholder on malformed input so every refusal takes the same path.
pub fn follow_up_token_matches(stored: Option<&str>, presented: Option<&str>) -> bool {
    let stored_lower = stored.map(str::to_ascii_lowercase).unwrap_or_default();
    let presented_lower = presented.map(str::to_ascii_lowercase).unwrap_or_default();
    let stored_ok = is_well_formed_hex_token_64(&stored_lower);
    let presented_ok = is_well_formed_hex_token_64(&presented_lower);
    let a = if stored_ok {
        stored_lower.as_str()
    } else {
        FOLLOW_UP_TOKEN_PLACEHOLDER
    };
    let b = if presented_ok {
        presented_lower.as_str()
    } else {
        FOLLOW_UP_TOKEN_PLACEHOLDER
    };
    let eq = timing_safe_equal(a, b);
    stored_ok && presented_ok && eq
}

/// Parses Node's `<followerId>-<64_hex_token>` credential (`readFormFollowUpCredential`).
pub fn parse_follow_up_credential(raw: &str) -> Option<(String, String)> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.len() != 36 + 1 + FORM_FOLLOW_UP_TOKEN_LENGTH {
        return None;
    }
    let sep = lower.rfind('-')?;
    if sep != 36 {
        return None;
    }
    let follower_id = &lower[..sep];
    let token = &lower[sep + 1..];
    if Uuid::parse_str(follower_id).is_err() || !is_well_formed_hex_token_64(token) {
        return None;
    }
    Some((follower_id.to_string(), token.to_string()))
}

/// Formats a follow-up link credential (`formatFormFollowUpCredential`).
pub fn format_follow_up_credential(follower_id: &str, token: &str) -> String {
    format!(
        "{}-{}",
        follower_id.to_ascii_lowercase(),
        token.to_ascii_lowercase()
    )
}

/// Validates and normalizes an email address as Node's `readFormFollowUpEmail` does.
pub(super) fn parse_follow_up_email(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.len() > FORM_FOLLOW_UP_EMAIL_MAX_LENGTH
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }
    let (local, domain) = trimmed.split_once('@')?;
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

pub(super) fn non_empty_claim(claims: &Value, key: &str) -> bool {
    match claims.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(_) => true,
    }
}

/// Verifies a signed `form-private-user-token-<formId>` JWT cookie and checks
/// the live `FormPrivateUserSession` record in `state.store`, mirroring Node's
/// `FormPrivateUserSessionService.findSignedInSessionOnRequest`.
///
/// Never trusts `x-form-visitor-email` or any other caller-asserted header.
pub(super) async fn find_signed_in_form_session(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    settings: FormSecuritySettings,
) -> Result<Option<ActiveFormPrivateUserSession>, PlatformError> {
    let cookie_name = form_private_user_cookie_name(&form.id);
    let Some(token) = extract_cookie_value(headers, &cookie_name) else {
        return Ok(None);
    };
    let Ok(claims) = verify_hs256_jwt::<Value>(&token, &state.config.token_signing_key) else {
        return Ok(None);
    };
    // Purpose check (`JSONWebToken.isFor(claims, FormPrivateUserSession)`).
    if claims.get("purpose").and_then(Value::as_str) != Some(FORM_PRIVATE_USER_SESSION_PURPOSE) {
        return Ok(None);
    }
    // Must not carry status page or SSO provider claims.
    if non_empty_claim(&claims, "statusPageId")
        || non_empty_claim(&claims, "ssoProviderId")
        || non_empty_claim(&claims, "ssoProviderType")
        || non_empty_claim(&claims, "projectSsoId")
    {
        return Ok(None);
    }
    // Check expiration against server clock.
    let now = state.config.now();
    let Some(exp) = claims.get("exp").and_then(Value::as_i64) else {
        return Ok(None);
    };
    if exp <= now.timestamp() {
        return Ok(None);
    }
    let (Some(form_id), Some(user_id), Some(session_id)) = (
        claims.get("formId").and_then(Value::as_str),
        claims.get("userId").and_then(Value::as_str),
        claims.get("sessionId").and_then(Value::as_str),
    ) else {
        return Ok(None);
    };
    if Uuid::parse_str(form_id).is_err()
        || Uuid::parse_str(user_id).is_err()
        || Uuid::parse_str(session_id).is_err()
    {
        return Ok(None);
    }
    if !form_id.eq_ignore_ascii_case(&form.id) {
        return Ok(None);
    }
    state
        .store
        .find_active_form_private_user_session(
            &form.id,
            session_id,
            user_id,
            settings.require_sso_for_login,
            now,
        )
        .await
}

/// The page a form is open on, which says who its visitor is.
#[derive(Debug, Clone, Copy)]
pub(super) enum FormPage<'a> {
    /// The form's own page: whoever signed in to the form.
    Own,
    /// A status page that shows the form (`StatusPageForms`): the private user signed in to
    /// that page, by their own address, and no one else.
    StatusPage {
        id: &'a str,
        reader: Option<&'a str>,
    },
}

impl<'a> FormPage<'a> {
    /// The address of the private user signed in to the status page the form is open on.
    pub(super) fn reader(self) -> Option<String> {
        match self {
            Self::Own => None,
            Self::StatusPage { reader, .. } => parse_follow_up_email(reader),
        }
    }

    /// The status page the form is open on, if it is open on one.
    pub(super) const fn status_page_id(self) -> Option<&'a str> {
        match self {
            Self::Own => None,
            Self::StatusPage { id, .. } => Some(id),
        }
    }
}

/// The address the form's visitor is signed in with (`verifiedVisitorEmail`), `None` when no
/// one is.
pub(super) async fn signed_in_form_visitor(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    settings: FormSecuritySettings,
    page: FormPage<'_>,
) -> Result<Option<String>, PlatformError> {
    match page {
        FormPage::StatusPage { .. } => Ok(page.reader()),
        FormPage::Own => Ok(find_signed_in_form_session(state, form, headers, settings)
            .await?
            .map(|session| session.email)),
    }
}

pub(super) async fn require_signed_in_form_session(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
) -> Result<ActiveFormPrivateUserSession, PlatformError> {
    let settings = state.store.get_form_security_settings(&form.id).await?;
    find_signed_in_form_session(state, form, headers, settings)
        .await?
        .ok_or_else(|| PlatformError::NotAuthenticated(FORM_SIGN_IN_REQUIRED_MESSAGE.to_string()))
}

/// Whether the form asks its visitors to sign in, who is signed in, and whether it still accepts
/// submissions: one that takes no more signs people in for the requests it took.
pub(super) async fn form_sign_in_state_response(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
) -> Result<Json<Value>, PlatformError> {
    if !form.require_sign_in {
        return Ok(Json(json!({
            "requireSignIn": false,
            "isSignedIn": false,
            "isAcceptingSubmissions": form.is_enabled,
        })));
    }
    let settings = state.store.get_form_security_settings(&form.id).await?;
    let session = find_signed_in_form_session(state, form, headers, settings).await?;
    let signed_in_as = session.as_ref().map(|s| s.email.as_str());
    Ok(Json(json!({
        "requireSignIn": true,
        "isSignedIn": signed_in_as.is_some(),
        "formId": form.id,
        "name": form.title,
        "signedInAs": signed_in_as,
        "isAcceptingSubmissions": form.is_enabled,
    })))
}

pub(super) async fn form_public_sign_in_state(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers, FormUse::FollowUp).await?;
    form_sign_in_state_response(&state, &form, &headers).await
}

pub(super) async fn form_public_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
) -> Result<Response, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_form_page_header(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers, FormUse::Submission).await?;
    if form.require_sign_in {
        require_signed_in_form_session(&state, &form, &headers).await?;
    }
    let inputs = pg_load_form_build_inputs(state.store.pg_pool(), &form, None).await?;
    let built = build_public_form(&form, &inputs, state.config.captcha.is_enabled());
    Ok(no_cache_json_response(built.public_json))
}

pub(super) async fn form_public_submit(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers, FormUse::Submission).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    submit_form_core(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_public_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers, FormUse::FollowUp).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_get(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_public_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers, FormUse::FollowUp).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_reply(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_public_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers, FormUse::FollowUp).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_add_person(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_public_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers, FormUse::FollowUp).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_stop(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_public_follow_up_mine(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers, FormUse::FollowUp).await?;
    handle_public_follow_up_mine(&state, &form, &headers).await
}

pub(super) async fn form_custom_domain_sign_in_state(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers, FormUse::FollowUp).await?;
    form_sign_in_state_response(&state, &form, &headers).await
}

pub(super) async fn form_custom_domain_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Response, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_form_page_header(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers, FormUse::Submission).await?;
    if form.require_sign_in {
        require_signed_in_form_session(&state, &form, &headers).await?;
    }
    let inputs = pg_load_form_build_inputs(state.store.pg_pool(), &form, None).await?;
    let built = build_public_form(&form, &inputs, state.config.captcha.is_enabled());
    Ok(no_cache_json_response(built.public_json))
}

pub(super) async fn form_custom_domain_submit(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers, FormUse::Submission).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    submit_form_core(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_custom_domain_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers, FormUse::FollowUp).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_get(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_custom_domain_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers, FormUse::FollowUp).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_reply(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_custom_domain_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers, FormUse::FollowUp).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_add_person(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_custom_domain_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers, FormUse::FollowUp).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_stop(&state, &form, &headers, &payload, FormPage::Own).await
}

pub(super) async fn form_custom_domain_follow_up_mine(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers, FormUse::FollowUp).await?;
    handle_public_follow_up_mine(&state, &form, &headers).await
}

/// `FormAPI`'s CNAME check (`FormDomainService.isVerificationTokenOfDomain`):
/// it passes only the token issued for the form domain the request was sent
/// to, both read in lower case, the token as a UUID and the host without its
/// port or a final dot.
pub(super) async fn form_custom_domain_cname_verification(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(token): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers).to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    let token = token.trim().to_ascii_lowercase();
    let form = if token.len() == 36 && Uuid::parse_str(&token).is_ok() {
        state.store.find_form_by_custom_domain(host).await?
    } else {
        None
    };
    form.filter(|form| {
        form.domains.iter().any(|domain| {
            domain.full_domain.eq_ignore_ascii_case(host)
                && domain.cname_verification_token == token
        })
    })
    .map(|_| Json(json!({})))
    .ok_or_else(|| PlatformError::BadData(CNAME_TOKEN_INVALID.to_string()))
}

/// The address a form is reached at (`FormService.getPublicFormUrl`): a custom domain
/// of it that is live, else its link on the installation.
pub(super) fn build_public_form_url(config: &PlatformConfig, form: &FormRecord) -> String {
    let link = format!("/accounts/form/{}", form.share_key);
    public_address(config, &form.domains, &link)
}

/// Builds the public follow-up URL emailed to a follower (`FormFollowUp.getLinkWithContext`).
///
/// When `status_page_context` is `Some((status_page_base_url, uses_individual_sign_in))`, builds
/// `{statusPageUrl}/requests?formId={form.id}&{request|followUp}=...` so visitors coming from a
/// status page return directly to that status page's Requests tab.
const URI_COMPONENT_ENCODE_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub(super) fn build_form_follow_up_url(
    config: &PlatformConfig,
    form: &FormRecord,
    submission_id: &str,
    follower_id: &str,
    access_token: &str,
    status_page_context: Option<(&str, bool)>,
) -> String {
    if let Some((sp_base, uses_individual_sign_in)) = status_page_context {
        let base = format!("{}/requests", sp_base.trim_end_matches('/'));
        let form_param = percent_encoding::utf8_percent_encode(&form.id, URI_COMPONENT_ENCODE_SET);
        if uses_individual_sign_in {
            let sub_param =
                percent_encoding::utf8_percent_encode(submission_id, URI_COMPONENT_ENCODE_SET);
            return format!("{base}?formId={form_param}&request={sub_param}");
        }
        let cred = format_follow_up_credential(follower_id, access_token);
        let cred_param = percent_encoding::utf8_percent_encode(&cred, URI_COMPONENT_ENCODE_SET);
        return format!("{base}?formId={form_param}&followUp={cred_param}");
    }
    let base = build_public_form_url(config, form);
    let sep = if base.contains('?') { '&' } else { '?' };
    if form.require_sign_in {
        format!("{base}{sep}request={submission_id}")
    } else {
        let cred = format_follow_up_credential(follower_id, access_token);
        format!("{base}{sep}followUp={cred}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        FormPrivateUserSessionRecord, InMemoryPlatformStore, StatusPageDomainRecord,
    };
    use axum::http::{header, HeaderValue};
    use chrono::Duration;
    use ou_crypto::sign_hs256_jwt;

    #[test]
    fn a_form_is_linked_by_a_domain_that_is_live_or_by_its_link_on_the_installation() {
        let domain = |name: &str, is_cname_verified: bool, is_ssl_provisioned: bool| {
            StatusPageDomainRecord {
                full_domain: format!("{name}.example.test"),
                is_cname_verified,
                is_ssl_provisioned,
                ..StatusPageDomainRecord::default()
            }
        };
        let added = domain("added", false, false);
        let pointing = domain("pointing", true, false);
        let live = domain("live", true, true);
        let own_certificate = StatusPageDomainRecord {
            is_custom_certificate: true,
            ..domain("own", true, false)
        };
        let its_link = "https://oneuptime.example.test/accounts/form/share-key-1";
        // How the installation is served, whether it issues certificates, the form's domains, the
        // newest first, and the form's address.
        for (http_protocol, issues, domains, address) in [
            ("https", true, vec![], its_link),
            ("https", true, vec![&added], its_link),
            ("https", true, vec![&pointing], its_link),
            (
                "https",
                true,
                vec![&added, &pointing, &live],
                "https://live.example.test",
            ),
            (
                "https",
                true,
                vec![&added, &own_certificate],
                "https://own.example.test",
            ),
            ("https", false, vec![&added], its_link),
            (
                "https",
                false,
                vec![&added, &pointing],
                "https://pointing.example.test",
            ),
            (
                "http",
                false,
                vec![&added],
                "http://oneuptime.example.test/accounts/form/share-key-1",
            ),
            (
                "http",
                false,
                vec![&pointing],
                "http://pointing.example.test",
            ),
            (
                "http",
                false,
                vec![&own_certificate],
                "https://own.example.test",
            ),
        ] {
            let config = PlatformConfig {
                http_protocol: http_protocol.to_string(),
                host: "oneuptime.example.test".to_string(),
                issues_free_custom_domain_certificates: issues,
                ..PlatformConfig::default()
            };
            let mut form = sample_form("form", "project", true);
            form.domains = domains.into_iter().cloned().collect();
            assert_eq!(build_public_form_url(&config, &form), address);
            assert_eq!(
                build_form_follow_up_url(&config, &form, "sub-1", "fol-1", "", None),
                format!("{address}?request=sub-1")
            );
        }
    }

    fn sample_form(form_id: &str, project_id: &str, require_sign_in: bool) -> FormRecord {
        FormRecord {
            id: form_id.to_string(),
            project_id: project_id.to_string(),
            share_key: "share-key-1".to_string(),
            title: "Support Form".to_string(),
            description: "Help".to_string(),
            is_enabled: true,
            require_sign_in,
            ..FormRecord::default()
        }
    }

    fn cookie_headers(
        cookie_name: &str,
        token: &str,
    ) -> Result<HeaderMap, Box<dyn std::error::Error>> {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{cookie_name}={token}"))?,
        );
        Ok(h)
    }

    /// What a form that takes submissions, or has follow-ups, opens on a plan with forms and
    /// below it. One that is on answers for its follow-ups itself, in words of their own.
    #[test]
    fn a_form_is_open_for_what_it_takes() {
        let config = PlatformConfig {
            is_billing_enabled: true,
            ..PlatformConfig::default()
        };
        for (takes_submissions, has_follow_ups, is_on_plan, opens) in [
            (true, true, true, [true, true]),
            (true, false, true, [true, true]),
            (false, true, true, [false, true]),
            (false, false, true, [false, false]),
            (true, true, false, [false, false]),
            (false, true, false, [false, false]),
        ] {
            let form = FormRecord {
                is_enabled: takes_submissions,
                enable_follow_ups: has_follow_ups,
                project_on_forms_plan: is_on_plan,
                ..sample_form("form", "project", false)
            };
            assert_eq!(
                [FormUse::Submission, FormUse::FollowUp]
                    .map(|wanted| is_form_open(&config, &form, wanted)),
                opens,
                "submissions: {takes_submissions}, follow-ups: {has_follow_ups}, plan: {is_on_plan}"
            );
        }
    }

    #[tokio::test]
    async fn form_private_user_session_validation_covers_all_jwt_and_state_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mem = Arc::new(InMemoryPlatformStore::new());
        let form_id = Uuid::new_v4().to_string();
        let other_form_id = Uuid::new_v4().to_string();
        let user_id = Uuid::new_v4().to_string();
        let session_id = Uuid::new_v4().to_string();
        let project_id = Uuid::new_v4().to_string();
        let form = sample_form(&form_id, &project_id, true);
        mem.seed_form(form.clone());

        let base_state = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState::with_components(
            PlatformConfig::default(),
            mem.clone(),
            base_state.data_source_executor.clone(),
            base_state.oauth_provider.clone(),
        ));
        let key = &state.config.token_signing_key;
        let cookie_name = form_private_user_cookie_name(&form_id);
        let now = state.config.now();
        let future_exp = (now + Duration::hours(1)).timestamp();
        let settings = FormSecuritySettings::default();

        // non_empty_claim & email/credential parsing edges
        let claims = json!({"a": null, "b": "   ", "c": "ok", "d": 1});
        assert!(!non_empty_claim(&claims, "missing"));
        assert!(!non_empty_claim(&claims, "a"));
        assert!(!non_empty_claim(&claims, "b"));
        assert!(non_empty_claim(&claims, "c"));
        assert!(non_empty_claim(&claims, "d"));
        assert!(parse_follow_up_email(Some("bad")).is_none());
        assert!(parse_follow_up_email(Some("a@.example.com")).is_none());
        assert!(parse_follow_up_email(Some("a@example.com.")).is_none());
        assert!(parse_follow_up_email(Some("a@b@c.com")).is_none());
        assert!(parse_follow_up_credential("no-hyphen").is_none());
        assert!(parse_follow_up_credential("short-").is_none());

        // No cookie & bad JWT
        assert!(
            find_signed_in_form_session(&state, &form, &HeaderMap::new(), settings)
                .await?
                .is_none()
        );
        assert!(find_signed_in_form_session(
            &state,
            &form,
            &cookie_headers(&cookie_name, "not.a.jwt")?,
            settings
        )
        .await?
        .is_none());

        // Reject wrong purpose, forbidden cross-surface claims, missing/expired exp,
        // missing/non-UUID IDs, and mismatched formId.
        let invalid_payloads = [
            json!({"purpose": "Other", "exp": future_exp}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE, "statusPageId": "sp", "exp": future_exp}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE, "ssoProviderId": "p", "exp": future_exp}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE, "ssoProviderType": "t", "exp": future_exp}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE, "projectSsoId": "s", "exp": future_exp}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE, "exp": (now - Duration::minutes(1)).timestamp()}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE, "exp": future_exp, "formId": form_id}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE, "exp": future_exp, "formId": "bad", "userId": user_id, "sessionId": session_id}),
            json!({"purpose": FORM_PRIVATE_USER_SESSION_PURPOSE, "exp": future_exp, "formId": other_form_id, "userId": user_id, "sessionId": session_id}),
        ];
        for payload in invalid_payloads {
            let tok = sign_hs256_jwt(&payload, key)?;
            let h = cookie_headers(&cookie_name, &tok)?;
            assert!(find_signed_in_form_session(&state, &form, &h, settings)
                .await?
                .is_none());
        }

        // Valid JWT + active session in store -> succeeds across find/require/sign_in_state/visitor.
        mem.seed_form_private_user_session(FormPrivateUserSessionRecord {
            session_id: session_id.clone(),
            form_id: form_id.clone(),
            private_user_id: user_id.clone(),
            email: "visitor@example.test".to_string(),
            is_revoked: false,
            refresh_token_expires_at: now + Duration::hours(2),
            is_login_code: false,
            is_sso_session: false,
        });
        let valid_tok = sign_hs256_jwt(
            &json!({
                "purpose": FORM_PRIVATE_USER_SESSION_PURPOSE,
                "exp": future_exp,
                "formId": form_id,
                "userId": user_id,
                "sessionId": session_id,
            }),
            key,
        )?;
        let authed = cookie_headers(&cookie_name, &valid_tok)?;
        let active = require_signed_in_form_session(&state, &form, &authed).await?;
        assert_eq!(active.email, "visitor@example.test");
        assert!(
            require_signed_in_form_session(&state, &form, &HeaderMap::new())
                .await
                .is_err()
        );

        assert_eq!(
            signed_in_form_visitor(&state, &form, &authed, settings, FormPage::Own).await?,
            Some("visitor@example.test".to_string())
        );
        let page_sp = FormPage::StatusPage {
            id: "sp-1",
            reader: Some("reader@example.test"),
        };
        assert_eq!(page_sp.status_page_id(), Some("sp-1"));
        assert_eq!(FormPage::Own.status_page_id(), None);
        assert_eq!(
            signed_in_form_visitor(&state, &form, &HeaderMap::new(), settings, page_sp).await?,
            Some("reader@example.test".to_string())
        );

        let sign_in_yes = form_sign_in_state_response(&state, &form, &authed).await?;
        assert_eq!(sign_in_yes.0["isSignedIn"], json!(true));
        assert_eq!(sign_in_yes.0["signedInAs"], json!("visitor@example.test"));

        let public_form = sample_form(&other_form_id, &project_id, false);
        let sign_in_no =
            form_sign_in_state_response(&state, &public_form, &HeaderMap::new()).await?;
        assert_eq!(sign_in_no.0["requireSignIn"], json!(false));

        // URL builders (http, https, custom domain, require_sign_in true/false)
        let cfg = PlatformConfig {
            http_protocol: "https".to_string(),
            host: "status.example.test".to_string(),
            ..PlatformConfig::default()
        };
        assert!(
            build_form_follow_up_url(&cfg, &form, "sub-1", "fol-1", "tok-1", None)
                .contains("?request=sub-1")
        );
        assert!(
            build_form_follow_up_url(&cfg, &public_form, "sub-1", "fol-1", "tok-1", None)
                .contains("?followUp=")
        );
        let sp_anon = build_form_follow_up_url(
            &cfg,
            &public_form,
            "sub-1",
            "fol-1",
            "tok-1",
            Some(("https://status.acme.test", false)),
        );
        assert!(sp_anon.starts_with("https://status.acme.test/requests?formId="));
        assert!(sp_anon.contains("&followUp="));
        let sp_signin = build_form_follow_up_url(
            &cfg,
            &form,
            "sub-1",
            "fol-1",
            "",
            Some(("https://status.acme.test/", true)),
        );
        assert!(sp_signin.starts_with("https://status.acme.test/requests?formId="));
        assert!(sp_signin.contains("&request=sub-1"));

        // CNAME verification
        let mut custom = public_form;
        let cname_tok = Uuid::new_v4().to_string();
        custom.domains = vec![StatusPageDomainRecord {
            full_domain: "forms.example.test".to_string(),
            cname_verification_token: cname_tok.clone(),
            ..StatusPageDomainRecord::default()
        }];
        mem.seed_form(custom);
        let mut dom_headers = HeaderMap::new();
        dom_headers.insert(
            header::HOST,
            HeaderValue::from_static("forms.example.test:443"),
        );
        assert!(form_custom_domain_cname_verification(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(dom_headers.clone()),
            Path("not-a-uuid".to_string()),
        )
        .await
        .is_err());
        assert!(form_custom_domain_cname_verification(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(dom_headers),
            Path(cname_tok),
        )
        .await
        .is_ok());

        Ok(())
    }
}
