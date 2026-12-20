//! Wave 5: `StatusPageAPI`, `StatusPageSubscriberAPI`, `StatusPageAnnouncementAPI`,
//! Status Page RSS & `/llms.txt`, `ScheduledMaintenanceAPI` (forward-only stages &
//! batched monitor pause/release), `FormAPI` (share-key & custom-domain public routes,
//! foreign-page origin guard, JSON body enforcement, separate read/submit rate limits),
//! and `FormFollowUpRecordAPI`.

use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::file_response::{
    attachment_response, cached_image_response, compute_etag, is_etag_matched,
    DEFAULT_STATUS_GREEN_FAVICON_PNG,
};
use crate::node_rows::object_id;
use crate::pg_forms_security::{canonical_follow_up_type, follow_up_target_table_and_column};
use crate::pg_store::{failed, id_of, SYSTEM_ACTOR};
use crate::public_form::{
    build_public_form, create_form_target_and_submission, get_form_questions_for_template,
    pg_load_form_build_inputs, read_form_fields, resolve_hidden_template_answers,
    sort_form_answers, validate_form_submission, FormTargetType, FORM_SUBMISSION_BODY_MESSAGE,
};
use crate::request_transport::is_https_request;
use crate::state::{
    verify_and_upgrade_master_password, ActiveFormPrivateUserSession, AttachmentHolder,
    AttachmentOwner, FormFollowUpDetail, FormFollowUpRecord, FormFollowerRecord, FormRecord,
    FormSecuritySettings, PlatformConfig, PlatformDomainState, StatusPageContent,
    StatusPageDomainRecord, StatusPageMasterPageImage, StatusPageMasterPageLink,
    StatusPageMasterPageRecord, StatusPageRecord, StoredFile,
};
use crate::status_page_content;
use crate::status_page_reach;
use crate::status_page_subscribers;
use crate::{
    assert_authenticated_project_principal, assert_can_write, caller_reads_in_project,
    custom_domain_readiness, ip_allowlist_allows, limit_password_attempts, PlatformError,
    RequestHeaders,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_base_api::extract_cookie_value;
use ou_crypto::{encrypt, sign_hs256_jwt, timing_safe_equal, verify_hs256_jwt};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, AuditEvent, DatabaseRequestType, WorkflowTriggerEvent};
use ou_domain_core::message_limits::MessageKind;
use ou_domain_core::MessageLimitError;
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::request_host::{normalize_request_host, request_host};
use ou_http_kit::ssrf::{is_forbidden_hostname, is_private_hostname, SsrfPolicy};
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_security::{
    sanitize_key_segment, FormRateLimit, FormRateLimitBucket, PublicDashboardRateLimit,
    PublicDashboardRateLimitBucket, RateLimitDecision, SameOriginRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Constants
// ============================================================================

/// A project attachment that is not there, or not the reader's (Node's words).
const ATTACHMENT_NOT_FOUND: &str = "Attachment not found";

/// Exact static HTML returned by legacy `GET /status-page-subscriber/unsubscribe/:id`
/// when the subscriber ID is invalid or unknown (never echoes request input).
pub const OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML: &str = "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\" /><meta name=\"robots\" content=\"noindex\" /><meta name=\"referrer\" content=\"no-referrer\" /><title>Unsubscribe link out of date</title></head><body><p>This unsubscribe link is out of date. To unsubscribe, use the unsubscribe link at the bottom of a recent message from the status page.</p></body></html>";

/// Header required on public form GET reads (`FormPublic.ts`).
pub const FORM_PAGE_HEADER: &str = "x-oneuptime-form";
/// Required value for `FORM_PAGE_HEADER`.
pub const FORM_PAGE_HEADER_VALUE: &str = "1";

// ============================================================================
// Pure Engines: Scheduled Maintenance State Machine & RSS / llms.txt Rendering
// ============================================================================

/// Escapes XML special characters for RSS 2.0 feeds and SVG badges.
pub fn escape_xml(input: &str) -> String {
    ou_config::escape::escape_xml(input)
}

/// Renders an RSS 2.0 XML document for a public Status Page reached at `link`.
pub fn render_status_page_rss(
    page: &StatusPageRecord,
    content: &StatusPageContent,
    link: &str,
) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<rss version=\"2.0\">\n<channel>\n");
    xml.push_str(&format!("<title>{}</title>\n", escape_xml(&page.name)));
    xml.push_str(&format!("<link>{}</link>\n", escape_xml(link)));
    xml.push_str(&format!(
        "<description>{}</description>\n",
        escape_xml(&page.description)
    ));

    for inc in &content.incidents {
        let title = inc
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Incident");
        let desc = inc.get("description").and_then(Value::as_str).unwrap_or("");
        let id = inc.get("id").and_then(Value::as_str).unwrap_or("incident");
        xml.push_str(&format!(
            "<item><title>{}</title><description>{}</description><guid>incident-{}</guid></item>\n",
            escape_xml(title),
            escape_xml(desc),
            escape_xml(id)
        ));
    }

    for ann in &content.announcements {
        let title = ann
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Announcement");
        let desc = ann.get("description").and_then(Value::as_str).unwrap_or("");
        let id = ann
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("announcement");
        xml.push_str(&format!(
            "<item><title>{}</title><description>{}</description><guid>announcement-{}</guid></item>\n",
            escape_xml(title),
            escape_xml(desc),
            escape_xml(id)
        ));
    }

    xml.push_str("</channel>\n</rss>\n");
    xml
}

/// What a status page's `/llms.txt` says, as StatusPage's LlmsTxt.ts writes
/// it: the page's title, what a status page is, and where its RSS feed and
/// its overview JSON are.
pub fn render_status_page_llms_txt(
    title: &str,
    rss_feed_url: &str,
    overview_api_url: &str,
) -> String {
    format!(
        "# {title} Status\n\n> This is a service status page powered by OneUptime. It shows real-time status, incidents, announcements, and maintenance events.\n\n- [RSS Feed]({rss_feed_url}): RSS feed of incidents, announcements, and maintenance events.\n- [Status Overview JSON]({overview_api_url}): Machine-readable JSON overview of the current status, resources, active incidents, announcements, and maintenance events (HTTP GET).\n"
    )
}

/// `{protocol}://{host}` of a request as Express's `req.protocol` and
/// `req.get("host")` read it behind OneUptime's own proxies: the first
/// X-Forwarded-Proto, else http, and the Host header as sent.
pub fn request_origin(headers: &HeaderMap) -> String {
    let protocol = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|protocol| !protocol.is_empty())
        .unwrap_or("http");
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    format!("{protocol}://{host}")
}

/// A status page's `/llms.txt` answer, as LlmsTxt.ts sends it: under the
/// page's own host, or - on its `/status-page/{id}` preview path - under that
/// path; its overview JSON always under the host's `/status-page-api`.
pub fn status_page_llms_txt_response(
    page: &StatusPageRecord,
    headers: &HeaderMap,
    is_preview: bool,
) -> Response {
    let origin = request_origin(headers);
    let base_url = if is_preview {
        format!("{origin}/status-page/{}", page.id)
    } else {
        origin.clone()
    };
    llms_txt_ok_response(
        render_status_page_llms_txt(
            &page.name,
            &format!("{base_url}/rss"),
            &format!("{origin}/status-page-api/overview/{}", page.id),
        ),
        page.is_search_engine_indexing_enabled,
    )
}

/// LlmsTxt.ts's answer for a status page it cannot serve: 404, not to be
/// indexed, "Status page not found" (sent by Express as HTML).
pub fn status_page_llms_not_found_response() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            ),
            (
                header::HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex"),
            ),
        ],
        "Status page not found",
    )
        .into_response()
}

// ============================================================================
// Router Mounting
// ============================================================================

/// Builds all `/api` routes for Status Pages, Scheduled Maintenance, and Forms.
pub fn api_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- StatusPage Assets / SEO / Badges / Attachments --
        .route("/status-page/seo/{statusPageIdOrDomain}", get(status_page_seo))
        .route(
            "/status-page/favicon/{statusPageIdOrDomain}",
            get(status_page_favicon),
        )
        .route(
            "/status-page/logo/{statusPageIdOrDomain}",
            get(status_page_logo),
        )
        .route(
            "/status-page/dark-theme-logo/{statusPageIdOrDomain}",
            get(status_page_dark_logo),
        )
        .route(
            "/status-page/cover-image/{statusPageIdOrDomain}",
            get(status_page_cover_image),
        )
        .route("/status-page/badge/{statusPageId}", get(status_page_badge))
        .route(
            "/status-page/incident-public-note/attachment/{statusPageId}/{incidentId}/{noteId}/{fileId}",
            get(status_page_content::incident_public_note_attachment),
        )
        .route(
            "/status-page/incident-episode-public-note/attachment/{statusPageId}/{episodeId}/{noteId}/{fileId}",
            get(status_page_content::incident_episode_public_note_attachment),
        )
        .route(
            "/status-page/incident/postmortem/attachment/{statusPageId}/{incidentId}/{fileId}",
            get(status_page_content::incident_postmortem_attachment),
        )
        .route(
            "/status-page/scheduled-maintenance-public-note/attachment/{statusPageId}/{scheduledMaintenanceId}/{noteId}/{fileId}",
            get(status_page_maintenance_note_attachment),
        )
        .route(
            "/status-page/status-page-announcement/attachment/{statusPageId}/{announcementId}/{fileId}",
            get(status_page_announcement_attachment),
        )
        // -- StatusPage Public / Private Data (GET & POST) --
        .route(
            "/status-page/overview/{statusPageIdOrDomain}",
            get(status_page_overview).post(status_page_overview),
        )
        .route(
            "/status-page/summary/{statusPageIdOrDomain}",
            get(status_page_summary).post(status_page_summary),
        )
        .route(
            "/status-page/incidents/{statusPageIdOrDomain}",
            get(status_page_incidents).post(status_page_incidents),
        )
        .route(
            "/status-page/incidents/{statusPageIdOrDomain}/{incidentId}",
            get(status_page_incident_item).post(status_page_incident_item),
        )
        .route(
            "/status-page/episodes/{statusPageIdOrDomain}",
            get(status_page_episodes).post(status_page_episodes),
        )
        .route(
            "/status-page/episodes/{statusPageIdOrDomain}/{episodeId}",
            get(status_page_episode_item).post(status_page_episode_item),
        )
        .route(
            "/status-page/scheduled-maintenance-events/{statusPageIdOrDomain}",
            get(status_page_maintenances).post(status_page_maintenances),
        )
        .route(
            "/status-page/scheduled-maintenance-events/{statusPageIdOrDomain}/{scheduledMaintenanceId}",
            get(status_page_maintenance_item).post(status_page_maintenance_item),
        )
        .route(
            "/status-page/announcements/{statusPageIdOrDomain}",
            get(status_page_content::announcements).post(status_page_content::announcements),
        )
        .route(
            "/status-page/announcements/{statusPageIdOrDomain}/{announcementId}",
            get(status_page_content::announcement).post(status_page_content::announcement),
        )
        .route(
            "/status-page/resources/{statusPageId}",
            post(status_page_resources),
        )
        .route(
            "/status-page/resources/{statusPageId}/{subscriberId}/{token}",
            post(status_page_subscriber_resources),
        )
        .route(
            "/status-page/uptime/{statusPageId}",
            post(status_page_uptime),
        )
        // -- StatusPage Auth & Domains --
        .route("/status-page/domain", post(status_page_domain_lookup))
        .route(
            "/status-page/master-page/{statusPageId}",
            get(status_page_master_page).post(status_page_master_page),
        )
        .route(
            "/status-page/master-password/{statusPageId}",
            post(status_page_master_password),
        )
        .route("/status-page/sso/{statusPageId}", post(status_page_sso))
        .route("/status-page/oidc/{statusPageId}", post(status_page_oidc))
        .route(
            "/status-page/cname-verification/{token}",
            get(status_page_cname_verification),
        )
        .route(
            "/status-page/custom-domain-readiness/{proof}",
            get(custom_domain_readiness::readiness_get)
                .post(custom_domain_readiness::readiness_post),
        )
        .route(
            "/status-page/.well-known/acme-challenge/{token}",
            get(status_page_acme_challenge),
        )
        .route(
            "/status-page/listing-monitors",
            post(crate::status_page_listing_monitors::post_status_pages_listing_monitors),
        )
        .route(
            "/status-page/test-email-report",
            post(crate::status_page_test_report::post_status_page_test_email_report),
        )
        // -- StatusPage Subscribers --
        .route(
            "/status-page/subscribe/{statusPageId}",
            post(status_page_subscribers::subscribe),
        )
        .route(
            "/status-page/manage-subscription/{statusPageId}",
            post(status_page_subscribers::manage_subscription),
        )
        .route(
            "/status-page/confirm-subscription/{statusPageSubscriberId}",
            get(status_page_subscribers::confirm_subscription),
        )
        .route(
            "/status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}",
            get(status_page_subscribers::get_unsubscribe_link_details)
                .post(status_page_subscribers::unsubscribe_with_link),
        )
        .route(
            "/status-page/update-subscription/{statusPageId}/{subscriberId}/{token}",
            put(status_page_subscribers::update_subscription),
        )
        .route(
            "/status-page/get-subscription/{statusPageId}/{subscriberId}/{token}",
            post(status_page_subscribers::get_subscription),
        )
        // -- Legacy StatusPageSubscriberAPI (non-mutating redirect without exposing token) --
        .route(
            "/status-page-subscriber/unsubscribe/{id}",
            get(legacy_status_page_unsubscribe),
        )
        // -- StatusPageAnnouncementAPI --
        .route(
            "/status-page-announcement/attachment/{projectId}/{announcementId}/{fileId}",
            get(announcement_attachment),
        )
        .route(
            "/status-page-announcement/reach",
            post(status_page_reach::announcement),
        )
        // -- Embedded Forms on Status Page --
        .route(
            "/status-page/forms/{statusPageId}",
            get(status_page_list_forms),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}",
            get(status_page_get_form),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/submit",
            post(status_page_submit_form),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/follow-up",
            post(status_page_form_follow_up),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/follow-up/reply",
            post(status_page_form_follow_up_reply),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/follow-up/people",
            post(status_page_form_follow_up_people),
        )
        .route(
            "/status-page/forms/{statusPageId}/{formId}/follow-up/stop",
            post(status_page_form_follow_up_stop),
        )
        // -- ScheduledMaintenanceAPI & Companions --
        // (`/scheduled-maintenance/generate-note-from-ai/:id`, which drafts a note with
        // OneUptime AI, is served by `ou-domain-incidents` with the other "Generate with AI"
        // routes.)
        .route(
            "/scheduled-maintenance/public-note-reach",
            post(status_page_reach::maintenance_public_note),
        )
        .route(
            "/scheduled-maintenance/reach",
            post(status_page_reach::maintenance_event),
        )
        .route(
            "/scheduled-maintenance-template/reach",
            post(status_page_reach::maintenance_template),
        )
        .route(
            "/scheduled-maintenance-external-calendar/{id}/read-now",
            post(crate::external_calendar_read_now::post_external_calendar_read_now),
        )
        .route(
            "/scheduled-maintenance-public-note/attachment/{projectId}/{noteId}/{fileId}",
            get(maintenance_public_note_attachment),
        )
        .route(
            "/scheduled-maintenance-internal-note/attachment/{projectId}/{noteId}/{fileId}",
            get(maintenance_internal_note_attachment),
        )
        // -- FormAPI (Share-Key Public Routes) --
        .route(
            "/form/public/{shareKey}/sign-in-state",
            get(form_public_sign_in_state),
        )
        .route("/form/public/{shareKey}", get(form_public_get))
        .route("/form/public/{shareKey}/submit", post(form_public_submit))
        .route(
            "/form/public/{shareKey}/follow-up",
            post(form_public_follow_up),
        )
        .route(
            "/form/public/{shareKey}/follow-up/reply",
            post(form_public_follow_up_reply),
        )
        .route(
            "/form/public/{shareKey}/follow-up/people",
            post(form_public_follow_up_people),
        )
        .route(
            "/form/public/{shareKey}/follow-up/stop",
            post(form_public_follow_up_stop),
        )
        .route(
            "/form/public/{shareKey}/follow-up/mine",
            get(form_public_follow_up_mine),
        )
        // -- FormAPI (Custom-Domain Public Routes) --
        .route(
            "/form/custom-domain/sign-in-state",
            get(form_custom_domain_sign_in_state),
        )
        .route("/form/custom-domain", get(form_custom_domain_get))
        .route(
            "/form/custom-domain/submit",
            post(form_custom_domain_submit),
        )
        .route(
            "/form/custom-domain/follow-up",
            post(form_custom_domain_follow_up),
        )
        .route(
            "/form/custom-domain/follow-up/reply",
            post(form_custom_domain_follow_up_reply),
        )
        .route(
            "/form/custom-domain/follow-up/people",
            post(form_custom_domain_follow_up_people),
        )
        .route(
            "/form/custom-domain/follow-up/stop",
            post(form_custom_domain_follow_up_stop),
        )
        .route(
            "/form/custom-domain/follow-up/mine",
            get(form_custom_domain_follow_up_mine),
        )
        .route(
            "/form/custom-domain/cname-verification/{token}",
            get(form_custom_domain_cname_verification),
        )
        // -- FormFollowUpRecordAPI (Staff Routes) --
        .route(
            "/form-follow-up/{recordType}/{recordId}",
            get(staff_follow_up_get),
        )
        .route(
            "/form-follow-up/{recordType}/{recordId}/reply",
            post(staff_follow_up_reply),
        )
        .route(
            "/form-follow-up/{recordType}/{recordId}/people",
            post(staff_follow_up_add_person),
        )
        .route(
            "/form-follow-up/{recordType}/{recordId}/people/{followerId}/remove",
            post(staff_follow_up_remove_person),
        )
}

/// Builds root-level Status Page RSS & `/llms.txt` routes (`StatusPage/Serve.ts`).
pub fn root_serve_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route("/rss", get(status_page_rss_by_host))
        .route(
            "/status-page/{statusPageId}/rss",
            get(status_page_rss_by_id),
        )
        .route(
            "/status-page/{statusPageId}/llms.txt",
            get(status_page_llms_by_id),
        )
}

// ============================================================================
// StatusPage Handlers
// ============================================================================

/// Node's answer for a status page that is not there or archived
/// (`STATUS_PAGE_NOT_FOUND_MESSAGE`).
const STATUS_PAGE_NOT_FOUND: &str = "Status Page not found";

/// Node's answer for a form that is not there, is off, or is not on the
/// status page named (`FORM_NOT_AVAILABLE_MESSAGE`).
const FORM_NOT_AVAILABLE: &str =
    "This form is not available. It may have been turned off, or the link may be out of date.";

async fn resolve_status_page(
    state: &PlatformDomainState,
    id_or_domain: &str,
) -> Result<StatusPageRecord, PlatformError> {
    let page = state
        .store
        .find_status_page(id_or_domain)
        .await?
        .ok_or_else(|| PlatformError::NotFound(STATUS_PAGE_NOT_FOUND.to_string()))?;
    if page.is_archived || page.is_project_blocked {
        return Err(PlatformError::NotFound(STATUS_PAGE_NOT_FOUND.to_string()));
    }
    Ok(page)
}

/// `STATUS_PAGE_SIGN_IN_TO_VIEW_MESSAGE`: a private page asked for by
/// somebody who is not signed in to it.
const SIGN_IN_TO_VIEW: &str =
    "You do not have access to this status page. Please sign in to view it.";
/// `MASTER_PASSWORD_REQUIRED_MESSAGE`.
const MASTER_PASSWORD_REQUIRED: &str = "Master password required";
/// `MASTER_PASSWORD_INVALID_MESSAGE`.
const MASTER_PASSWORD_INVALID: &str = "Invalid master password. Please try again.";
/// `MASTER_PASSWORD_COOKIE_IDENTIFIER`: the type its token carries, and the
/// start of its cookie's name (`CookieName.StatusPageMasterPassword`).
const MASTER_PASSWORD_COOKIE: &str = "status-page-master-password";
/// `MASTER_PASSWORD_COOKIE_MAX_AGE_IN_DAYS` (7), in seconds.
const MASTER_PASSWORD_COOKIE_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;

/// What the master password's cookie holds (`setStatusPageMasterPasswordCookie`).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MasterPasswordClaims {
    status_page_id: String,
    #[serde(rename = "type")]
    kind: String,
    exp: i64,
}

/// The cookie a status page's master password is remembered in (`getStatusPageMasterPasswordKey`).
fn master_password_cookie_name(status_page_id: &str) -> String {
    format!("{MASTER_PASSWORD_COOKIE}-{status_page_id}")
}

/// `hasValidMasterPasswordCookie`: the request carries this page's master
/// password token, signed by this installation and not expired.
fn has_valid_master_password_cookie(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
) -> bool {
    extract_cookie_value(headers, &master_password_cookie_name(status_page_id))
        .and_then(|token| {
            verify_hs256_jwt::<MasterPasswordClaims>(&token, &state.config.token_signing_key).ok()
        })
        .is_some_and(|claims| {
            claims.status_page_id == status_page_id
                && claims.kind == MASTER_PASSWORD_COOKIE
                && claims.exp > state.config.now().timestamp()
        })
}

/// Extracts a string or `{"_type": "ObjectID", "value": "..."}` claim from a verified JWT.
fn status_page_jwt_id_claim(claims: &Map<String, Value>, key: &str) -> Option<String> {
    match claims.get(key)? {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        _ => None,
    }
}

/// The address of the private user signed in to this status page on this request
/// (`StatusPageService.getSignedInPrivateUserEmail`), `None` when no one is: the page's own
/// sign-in cookie (`user-token-{statusPageId}`), signed by `ou-auth` or Node, and the session
/// behind it read live from the store. The address is the private user's own, never the
/// token's.
pub(crate) async fn signed_in_status_page_reader(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
) -> Result<Option<String>, PlatformError> {
    let cookie_name = format!("user-token-{status_page_id}");
    let Some(token) = extract_cookie_value(headers, &cookie_name) else {
        return Ok(None);
    };
    let Ok(claims) =
        verify_hs256_jwt::<Map<String, Value>>(&token, &state.config.token_signing_key)
    else {
        return Ok(None);
    };
    let is_live = claims
        .get("exp")
        .and_then(Value::as_i64)
        .is_some_and(|exp| exp > state.config.now().timestamp());
    let is_for_this_page = status_page_jwt_id_claim(&claims, "statusPageId")
        .is_some_and(|page| page.eq_ignore_ascii_case(status_page_id));
    let is_a_session = match claims.get("purpose") {
        None => true,
        Some(purpose) => purpose.as_str() == Some("status-page-session"),
    };
    if !is_live || !is_for_this_page || !is_a_session {
        return Ok(None);
    }
    let (Some(session_id), Some(user_id)) = (
        status_page_jwt_id_claim(&claims, "sessionId"),
        status_page_jwt_id_claim(&claims, "userId"),
    ) else {
        return Ok(None);
    };
    state
        .store
        .signed_in_status_page_reader(status_page_id, &session_id, &user_id)
        .await
}

/// A status page its caller may read (`StatusPageService.hasReadAccess`): one that is there,
/// not archived and of no blocked project. An IP allow list is asked first, of a public page
/// too; then the page is public, or private with a live private user session
/// (`user-token-{id}`) or its master password's cookie (`status-page-master-password-{id}`).
pub(crate) async fn resolve_readable_status_page(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
) -> Result<StatusPageRecord, PlatformError> {
    let page = resolve_status_page(state, id_or_domain).await?;
    if !ip_allowlist_allows(&page.ip_allowlist, headers.client_ip()) {
        return Err(PlatformError::Forbidden(match headers.client_ip() {
            Some(ip) => {
                format!("Your IP address {ip} is blocked from accessing this status page.")
            }
            None => "Unable to verify IP address for status page access.".to_string(),
        }));
    }
    if page.is_public {
        return Ok(page);
    }
    if signed_in_status_page_reader(state, headers, &page.id)
        .await?
        .is_some()
    {
        return Ok(page);
    }
    if page.master_password.is_some() {
        if has_valid_master_password_cookie(state, headers, &page.id) {
            return Ok(page);
        }
        return Err(PlatformError::NotAuthenticated(
            MASTER_PASSWORD_REQUIRED.to_string(),
        ));
    }
    Err(PlatformError::NotAuthenticated(SIGN_IN_TO_VIEW.to_string()))
}

fn public_page_not_found_response() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            ),
            (
                header::HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex"),
            ),
        ],
        "Not found.",
    )
        .into_response()
}

/// The public page a feed is asked for, when whoever asks may read it.
async fn public_feed_page(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
) -> Result<Option<StatusPageRecord>, PlatformError> {
    match resolve_readable_status_page(state, headers, id_or_domain).await {
        Ok(page) => Ok(Some(page).filter(|page| page.is_public)),
        Err(
            PlatformError::NotFound(_)
            | PlatformError::Forbidden(_)
            | PlatformError::NotAuthenticated(_),
        ) => Ok(None),
        Err(failed) => Err(failed),
    }
}

async fn status_page_rss_by_host(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Response, PlatformError> {
    let host = extract_host_without_port(&headers);
    Ok(match public_feed_page(&state, &headers, &host).await? {
        Some(page) => rss_response(&state, &page).await?,
        None => public_page_not_found_response(),
    })
}

async fn status_page_rss_by_id(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    Ok(
        match public_feed_page(&state, &headers, &status_page_id).await? {
            Some(page) => rss_response(&state, &page).await?,
            None => public_page_not_found_response(),
        },
    )
}

async fn rss_response(
    state: &PlatformDomainState,
    page: &StatusPageRecord,
) -> Result<Response, PlatformError> {
    let content = state.store.status_page_content(&page.id).await?;
    let link = status_page_url(&state.config, &page.id, &page.domains);
    let body = render_status_page_rss(page, &content, &link);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/rss+xml; charset=utf-8"),
    );
    if !page.is_search_engine_indexing_enabled {
        headers.insert(
            header::HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        );
    }
    Ok((StatusCode::OK, headers, body).into_response())
}

async fn status_page_llms_by_id(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    Ok(match state.store.find_status_page(&status_page_id).await? {
        Some(page) if is_status_page_llms_txt_served(&page) => {
            status_page_llms_txt_response(&page, &headers, true)
        }
        _ => status_page_llms_not_found_response(),
    })
}

/// Whether a status page's `llms.txt` is served: for a public page that is there - not
/// archived, not of a blocked project, which read as no page at all. It names only the page's
/// title and the addresses of its feed and API (Node's `handleLlmsTxt`), which say nothing the
/// page's own access does not decide.
pub(crate) fn is_status_page_llms_txt_served(page: &StatusPageRecord) -> bool {
    page.is_public && !page.is_archived && !page.is_project_blocked
}

/// Shared response builder for `/llms.txt`.
pub fn llms_txt_ok_response(body: String, allow_indexing: bool) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    // Both LlmsTxt.ts (status page and public dashboard) let it be kept ten minutes.
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=600"),
    );
    if !allow_indexing {
        headers.insert(
            header::HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        );
    }
    (StatusCode::OK, headers, body).into_response()
}

/// Public status page image cache lifetime (`STATUS_PAGE_IMAGE_MAX_AGE_SECONDS = 300`).
const PUBLIC_STATUS_PAGE_IMAGE_CACHE_CONTROL: &str = "public, max-age=300";
/// Private status page image cache policy.
const PRIVATE_STATUS_PAGE_IMAGE_CACHE_CONTROL: &str = "private, max-age=300";
/// Public status page badge cache policy (`PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL`).
const PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL: &str =
    "public, max-age=30, stale-while-revalidate=60";

fn status_page_public_title(page: &StatusPageRecord) -> &str {
    page.page_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let trimmed = page.name.trim();
            if trimmed.is_empty() {
                "Status Page"
            } else {
                trimmed
            }
        })
}

fn status_page_public_description(page: &StatusPageRecord) -> &str {
    page.page_description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(page.description.as_str())
}

pub(crate) fn is_status_page_record_open_to_everyone(page: &StatusPageRecord) -> bool {
    !page.is_archived
        && !page.is_project_blocked
        && page.is_public
        && page.ip_allowlist.is_empty()
        && !page.require_sso_for_login
        && page.master_password.is_none()
}

async fn status_page_seo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    let page = resolve_status_page(&state, &id_or_domain).await?;
    let payload = json!({
        "_id": page.id,
        "id": page.id,
        "title": status_page_public_title(&page),
        "description": status_page_public_description(&page),
        "defaultLanguage": page.default_language,
        "isPublic": page.is_public,
        "isSearchEngineIndexingEnabled": page.is_search_engine_indexing_enabled,
        "theme": page.theme.as_deref().unwrap_or("Light"),
        "visualTheme": page.visual_theme.as_deref().unwrap_or("Modern"),
    });
    Ok(status_page_content::status_page_json(
        &Method::GET,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &payload,
    ))
}

async fn status_page_asset_inner(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    id_or_domain: &str,
    asset_key: &str,
    default_content_type: &'static str,
    not_found_message: &'static str,
    default_fallback: Option<(&'static [u8], &'static str)>,
) -> Result<Response, PlatformError> {
    let page = resolve_status_page(state, id_or_domain).await?;
    let cache_control = if is_status_page_record_open_to_everyone(&page) {
        PUBLIC_STATUS_PAGE_IMAGE_CACHE_CONTROL
    } else {
        PRIVATE_STATUS_PAGE_IMAGE_CACHE_CONTROL
    };
    if let Some(bytes) = page.assets.get(asset_key).cloned() {
        return Ok(cached_image_response(
            bytes,
            page.asset_file_types.get(asset_key).map(String::as_str),
            default_content_type,
            cache_control,
            headers,
        ));
    }
    if let Some((fallback_bytes, fallback_ct)) = default_fallback {
        return Ok(cached_image_response(
            fallback_bytes.to_vec(),
            Some(fallback_ct),
            fallback_ct,
            cache_control,
            headers,
        ));
    }
    Err(PlatformError::NotFound(not_found_message.to_string()))
}

async fn status_page_favicon(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "favicon",
        "image/x-icon",
        "Status Page not found",
        Some((DEFAULT_STATUS_GREEN_FAVICON_PNG, "image/png")),
    )
    .await
}

async fn status_page_logo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "logo",
        "image/png",
        "Status Page logo not found",
        None,
    )
    .await
}

async fn status_page_dark_logo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "dark-theme-logo",
        "image/png",
        "Status Page dark theme logo not found",
        None,
    )
    .await
}

async fn status_page_cover_image(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "cover-image",
        "image/png",
        "Status Page cover image not found",
        None,
    )
    .await
}

/// What the badge route's `?token=` holds, as Express's query parser reads it.
enum BadgeTokenParam {
    /// No token, or an empty one.
    Missing,
    /// More than one, or `token[...]`: an array or an object, which the
    /// route's hashing refuses.
    Unreadable,
    /// The one token given.
    Given(String),
}

fn badge_token_param(query: Option<&str>) -> BadgeTokenParam {
    let mut tokens = Vec::new();
    let mut structured = false;
    for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if key == "token" {
            tokens.push(value.into_owned());
        } else if key.starts_with("token[") {
            structured = true;
        }
    }
    match tokens.as_slice() {
        _ if structured || tokens.len() > 1 => BadgeTokenParam::Unreadable,
        [token] if !token.is_empty() => BadgeTokenParam::Given(token.clone()),
        _ => BadgeTokenParam::Missing,
    }
}

/// A text answer of the badge route (`res.status(code).send(text)`).
fn badge_text(status: StatusCode, text: &'static str) -> Response {
    (
        status,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        text,
    )
        .into_response()
}

/// `GET /status-page/badge/{statusPageId}?token=`: the page's overall status as
/// an SVG badge, for a page that shows one, to a link carrying its token
/// (`StatusPageService.findOneByPresentedKey` on `embeddedOverallStatusToken`,
/// compared in constant time). Every failure is Node's catch-all 500.
async fn status_page_badge(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let token = match badge_token_param(query.as_deref()) {
        BadgeTokenParam::Missing => {
            return badge_text(StatusCode::BAD_REQUEST, "Token is required");
        }
        BadgeTokenParam::Unreadable => {
            return badge_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
        BadgeTokenParam::Given(token) => token,
    };
    // An id that is no id is refused before the database is asked, as a
    // BadDataException the route answers as any other error.
    if !is_uuid(&status_page_id) {
        return badge_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
    }
    let badge = match state.store.find_status_page_badge(&status_page_id).await {
        Ok(badge) => badge,
        Err(_) => {
            return badge_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };
    // PresentedKey.matches: compared whatever the inputs, then refused when
    // either side is empty.
    let stored = badge
        .as_ref()
        .and_then(|badge| badge.token.clone())
        .unwrap_or_default();
    let is_equal = timing_safe_equal(&token, &stored);
    if badge.is_none() || stored.is_empty() || !is_equal {
        return badge_text(StatusCode::NOT_FOUND, "Status badge not found or disabled");
    }
    match render_badge(&state, &headers, &status_page_id).await {
        Ok(response) => response,
        Err(_) => badge_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
    }
}

/// Renders Node's exact 150x20 colored status SVG badge (`StatusPageAPI.ts:1473-1491`).
pub fn render_status_badge_svg(status_name: &str, status_color: &str) -> String {
    let name = escape_xml(status_name);
    let color = escape_xml(status_color);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"150\" height=\"20\">\n\
  <linearGradient id=\"b\" x2=\"0\" y2=\"100%\">\n\
    <stop offset=\"0\" stop-color=\"#bbb\" stop-opacity=\".1\"/>\n\
    <stop offset=\"1\" stop-opacity=\".1\"/>\n\
  </linearGradient>\n\
  <mask id=\"a\">\n\
    <rect width=\"150\" height=\"20\" rx=\"3\" fill=\"#fff\"/>\n\
  </mask>\n\
  <g mask=\"url(#a)\">\n\
    <path fill=\"#555\" d=\"M0 0h50v20H0z\"/>\n\
    <path fill=\"{color}\" d=\"M50 0h100v20H50z\"/>\n\
    <path fill=\"url(#b)\" d=\"M0 0h150v20H0z\"/>\n\
  </g>\n\
  <g fill=\"#fff\" text-anchor=\"middle\" font-family=\"DejaVu Sans,Verdana,Geneva,sans-serif\" font-size=\"11\">\n\
    <text x=\"25\" y=\"15\" fill=\"#010101\" fill-opacity=\".3\">status</text>\n\
    <text x=\"25\" y=\"14\">status</text>\n\
    <text x=\"100\" y=\"15\" fill=\"#010101\" fill-opacity=\".3\">{name}</text>\n\
    <text x=\"100\" y=\"14\">{name}</text>\n\
  </g>\n\
</svg>"
    )
}

fn default_color_for_status_name(name: &str) -> &'static str {
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("operational") || lower == "up" {
        "#2ab57d"
    } else if lower.contains("degraded") || lower.contains("partial") || lower.contains("warning") {
        "#f59e0b"
    } else if lower.contains("offline") || lower.contains("outage") || lower.contains("down") {
        "#ef4444"
    } else if lower.contains("not monitored") {
        "#6b7280"
    } else {
        "#808080"
    }
}

async fn render_badge(
    state: &PlatformDomainState,
    request_headers: &HeaderMap,
    status_page_id: &str,
) -> Result<Response, PlatformError> {
    let (status_name, status_color) =
        if state.store.pg_pool().is_some() && id_of(status_page_id).is_some() {
            let page_uuid = id_of(status_page_id)
                .ok_or_else(|| PlatformError::BadData("Invalid status page ID.".to_string()))?;
            status_page_content::badge_status(state, page_uuid).await?
        } else {
            let page = resolve_status_page(state, status_page_id).await?;
            let content = state.store.status_page_content(&page.id).await?;
            let name = if content.overall_status.trim().is_empty() {
                "Unknown".to_string()
            } else {
                content.overall_status
            };
            let color = default_color_for_status_name(&name).to_string();
            (name, color)
        };

    let svg = render_status_badge_svg(&status_name, &status_color);
    let etag = compute_etag(svg.as_bytes());
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL),
    );
    if let Ok(etag_val) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, etag_val);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; script-src 'none'; object-src 'none'"),
    );

    if is_etag_matched(request_headers, &etag) {
        return Ok((StatusCode::NOT_MODIFIED, headers, Vec::new()).into_response());
    }

    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/svg+xml; charset=utf-8"),
    );
    Ok((StatusCode::OK, headers, svg).into_response())
}

/// A file of `holder`, uploaded in `project_id` (`FileOwnership.findProjectAttachment`):
/// one of its files, of the project it belongs to. Ids are compared in lower case.
async fn project_attachment(
    state: &PlatformDomainState,
    holder: &AttachmentHolder,
    file_id: &str,
    project_id: &str,
) -> Result<Option<StoredFile>, PlatformError> {
    let file_id = file_id.to_lowercase();
    if !holder
        .file_ids
        .iter()
        .any(|attached| attached.to_lowercase() == file_id)
    {
        return Ok(None);
    }
    Ok(state.store.get_file(&file_id).await?.filter(|file| {
        file.project_id
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(project_id))
    }))
}

pub(crate) fn attachment_not_found() -> PlatformError {
    PlatformError::NotFound(ATTACHMENT_NOT_FOUND.to_string())
}

/// `GET /status-page/status-page-announcement/attachment/{statusPageId}/{announcementId}/{fileId}`:
/// a file of an announcement the page shows, to anyone who may read the page.
async fn status_page_announcement_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, announcement_id, file_id)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &announcement_id, &file_id]
        .iter()
        .all(|id| is_uuid(id))
    {
        return Err(attachment_not_found());
    }
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if !page.show_announcements {
        return Err(attachment_not_found());
    }
    // Only an announcement the page shows already (`shownAnnouncements`).
    let now = state.config.now();
    let holder = state
        .store
        .find_attachment_holder(AttachmentOwner::StatusPageAnnouncement, &announcement_id)
        .await?
        .filter(|holder| {
            holder.project_id.eq_ignore_ascii_case(&page.project_id)
                && holder
                    .status_page_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&page.id))
                && holder.show_at.is_some_and(|show_at| show_at <= now)
        })
        .ok_or_else(attachment_not_found)?;
    let file = project_attachment(&state, &holder, &file_id, &page.project_id)
        .await?
        .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

/// `GET /status-page/scheduled-maintenance-public-note/attachment/{statusPageId}/{scheduledMaintenanceId}/{noteId}/{fileId}`:
/// a file of a published note of an event the page shows.
async fn status_page_maintenance_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, maintenance_id, note_id, file_id)): Path<(
        String,
        String,
        String,
        String,
    )>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &maintenance_id, &note_id, &file_id]
        .iter()
        .all(|id| is_uuid(id))
    {
        return Err(attachment_not_found());
    }
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if !page.show_scheduled_maintenance_events {
        return Err(attachment_not_found());
    }
    // Only an event the page shows (`shownScheduledMaintenance`).
    let now = state.config.now();
    state
        .store
        .get_scheduled_maintenance(&page.project_id, &maintenance_id)
        .await?
        .filter(|event| {
            event.is_visible_on_status_page
                && event.publish_on_status_page_at.is_none_or(|at| at <= now)
                && event
                    .status_page_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&page.id))
        })
        .ok_or_else(attachment_not_found)?;
    // Published notes only: one waiting for approval is shown nowhere.
    let holder = state
        .store
        .find_attachment_holder(AttachmentOwner::ScheduledMaintenancePublicNote, &note_id)
        .await?
        .filter(|note| {
            note.is_published
                && note.project_id.eq_ignore_ascii_case(&page.project_id)
                && note
                    .scheduled_maintenance_id
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&maintenance_id))
        })
        .ok_or_else(attachment_not_found)?;
    let file = project_attachment(&state, &holder, &file_id, &page.project_id)
        .await?
        .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

async fn status_page_overview(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
    Query(query): Query<status_page_content::OverviewQuery>,
    body: Bytes,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::overview(
            &state,
            &method,
            &headers,
            &id_or_domain,
            &query,
            &body,
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let payload = json!({
        "statusPage": {
            "id": page.id,
            "name": page.name,
            "description": page.description,
            "isPublic": page.is_public,
            "overallStatus": content.overall_status,
            "uptimePercentage": content.uptime_percentage,
        },
        "resources": content.resources,
        "incidents": content.incidents,
        "episodes": content.episodes,
        "scheduledMaintenanceEvents": content.scheduled_maintenances,
        "announcements": content.announcements,
    });
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &payload,
    ))
}

async fn status_page_summary(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::summary(&state, &method, &headers, &id_or_domain).await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let overall_status = if content.overall_status.trim().is_empty() {
        Value::Null
    } else {
        let color = default_color_for_status_name(&content.overall_status);
        let is_op = content
            .overall_status
            .trim()
            .eq_ignore_ascii_case("Operational");
        json!({
            "name": content.overall_status,
            "color": color,
            "isOperational": is_op,
        })
    };
    let resources: Vec<Value> = content
        .resources
        .iter()
        .filter_map(|r| {
            let id = r
                .get("id")
                .or_else(|| r.get("_id"))
                .and_then(Value::as_str)?
                .to_string();
            let name = r
                .get("displayName")
                .or_else(|| r.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let status_name = r
                .get("currentStatus")
                .and_then(|s| s.get("name").and_then(Value::as_str))
                .or_else(|| r.get("status").and_then(Value::as_str))
                .unwrap_or("Operational");
            let is_monitored = r
                .get("isMonitored")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let current_status = if is_monitored {
                json!({
                    "name": status_name,
                    "color": default_color_for_status_name(status_name),
                    "isOperational": status_name.eq_ignore_ascii_case("Operational"),
                })
            } else {
                Value::Null
            };
            Some(json!({
                "id": id,
                "name": name,
                "groupName": r.get("groupName").cloned().unwrap_or(Value::Null),
                "currentStatus": current_status,
                "isMonitored": is_monitored,
                "isUnderMaintenance": r.get("isUnderMaintenance").and_then(Value::as_bool).unwrap_or(false),
            }))
        })
        .collect();
    let active_incidents: Vec<Value> = content
        .incidents
        .iter()
        .filter(|inc| {
            inc.get("isResolved").and_then(Value::as_bool) != Some(true)
                && inc.get("isResolvedState").and_then(Value::as_bool) != Some(true)
                && inc
                    .get("currentIncidentState")
                    .and_then(|s| s.get("isResolvedState").and_then(Value::as_bool))
                    != Some(true)
        })
        .filter_map(|inc| {
            let id = inc
                .get("id")
                .or_else(|| inc.get("_id"))
                .and_then(Value::as_str)?;
            Some(json!({
                "id": id,
                "title": inc.get("title").and_then(Value::as_str).unwrap_or(""),
                "declaredAt": inc.get("declaredAt").cloned().unwrap_or(Value::Null),
                "state": inc.get("state").cloned().unwrap_or(Value::Null),
                "severity": inc.get("severity").cloned().unwrap_or(Value::Null),
                "affectedResourceIds": inc.get("affectedResourceIds").cloned().unwrap_or_else(|| json!([])),
            }))
        })
        .collect();
    let mut ongoing = Vec::new();
    let mut upcoming = Vec::new();
    for ev in &content.scheduled_maintenances {
        let Some(id) = ev
            .get("id")
            .or_else(|| ev.get("_id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let state_str = ev.get("state").and_then(Value::as_str).unwrap_or("");
        if state_str.eq_ignore_ascii_case("Ended") || state_str.eq_ignore_ascii_case("Completed") {
            continue;
        }
        let item = json!({
            "id": id,
            "title": ev.get("title").and_then(Value::as_str).unwrap_or(""),
            "startsAt": ev.get("startsAt").cloned().unwrap_or(Value::Null),
            "endsAt": ev.get("endsAt").cloned().unwrap_or(Value::Null),
            "state": if state_str.is_empty() { Value::Null } else { json!(state_str) },
            "affectedResourceIds": ev.get("affectedResourceIds").cloned().unwrap_or_else(|| json!([])),
        });
        if state_str.eq_ignore_ascii_case("Ongoing") {
            ongoing.push(item);
        } else {
            upcoming.push(item);
        }
    }
    let payload = json!({
        "overallStatus": overall_status,
        "resources": resources,
        "activeIncidents": active_incidents,
        "ongoingScheduledMaintenance": ongoing,
        "upcomingScheduledMaintenance": upcoming,
    });
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &payload,
    ))
}

#[derive(Deserialize, Default)]
struct IncidentCategoryQuery {
    category: Option<String>,
}

async fn status_page_incidents(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
    Query(query): Query<IncidentCategoryQuery>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::incidents(
            &state,
            &method,
            &headers,
            &id_or_domain,
            None,
            query.category.as_deref(),
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "incidents": content.incidents }),
    ))
}

async fn status_page_incident_item(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path((id_or_domain, incident_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::incidents(
            &state,
            &method,
            &headers,
            &id_or_domain,
            Some(&incident_id),
            None,
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let item = content
        .incidents
        .iter()
        .find(|i| i.get("id").and_then(Value::as_str) == Some(incident_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Incident not found.".to_string()))?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "incident": item }),
    ))
}

async fn status_page_episodes(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::episodes(&state, &method, &headers, &id_or_domain, None).await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "episodes": content.episodes }),
    ))
}

async fn status_page_episode_item(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path((id_or_domain, episode_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::episodes(
            &state,
            &method,
            &headers,
            &id_or_domain,
            Some(&episode_id),
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let item = content
        .episodes
        .iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(episode_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Episode not found.".to_string()))?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "episode": item }),
    ))
}

async fn status_page_maintenances(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::maintenances(&state, &method, &headers, &id_or_domain, None)
            .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "scheduledMaintenanceEvents": content.scheduled_maintenances }),
    ))
}

async fn status_page_maintenance_item(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path((id_or_domain, maintenance_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::maintenances(
            &state,
            &method,
            &headers,
            &id_or_domain,
            Some(&maintenance_id),
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let item = content
        .scheduled_maintenances
        .iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some(maintenance_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Scheduled maintenance not found.".to_string()))?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "scheduledMaintenance": item }),
    ))
}

async fn load_subscribable_resources(
    state: &PlatformDomainState,
    page_id: &str,
) -> Result<Vec<Value>, PlatformError> {
    if let (Some(pool), Some(page_uuid)) = (state.store.pg_pool(), id_of(page_id)) {
        let rows = sqlx::query(
            r#"SELECT r."_id",
                      r."displayName",
                      r."order",
                      g."_id" AS "groupId",
                      g."name" AS "groupName",
                      g."order" AS "groupOrder"
               FROM "StatusPageResource" r
               LEFT JOIN "Monitor" m
                 ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL
               LEFT JOIN "StatusPageGroup" g
                 ON g."_id" = r."statusPageGroupId" AND g."deletedAt" IS NULL
               WHERE r."statusPageId" = $1
                 AND r."deletedAt" IS NULL
                 AND (r."monitorId" IS NULL OR COALESCE(m."isArchived", FALSE) = FALSE)
               ORDER BY r."order" ASC NULLS LAST, r."createdAt" ASC
               LIMIT 1000"#,
        )
        .bind(page_uuid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let rid: Uuid = row.try_get("_id").map_err(failed)?;
            let display_name: Option<String> = row.try_get("displayName").map_err(failed)?;
            let order: Option<i32> = row.try_get("order").map_err(failed)?;
            let group_id: Option<Uuid> = row.try_get("groupId").map_err(failed)?;
            let mut item = Map::new();
            item.insert("_id".to_string(), json!(rid.to_string()));
            if let Some(name) = display_name {
                item.insert("displayName".to_string(), json!(name));
            }
            if let Some(ord) = order {
                item.insert("order".to_string(), json!(ord));
            }
            if let Some(gid) = group_id {
                let gname: Option<String> = row.try_get("groupName").map_err(failed)?;
                let gorder: Option<i32> = row.try_get("groupOrder").map_err(failed)?;
                item.insert(
                    "statusPageGroup".to_string(),
                    json!({
                        "_id": gid.to_string(),
                        "name": gname,
                        "order": gorder,
                    }),
                );
            }
            out.push(Value::Object(item));
        }
        return Ok(out);
    }
    let content = state.store.status_page_content(page_id).await?;
    Ok(content.resources)
}

fn entity_array_response(items: Vec<Value>) -> Value {
    let count = items.len();
    json!({
        "data": items,
        "count": count,
        "limit": 1000,
        "skip": 0,
    })
}

async fn status_page_resources(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let items = load_subscribable_resources(&state, &page.id).await?;
    Ok(Json(entity_array_response(items)))
}

/// Token-authenticated resources list for the manage subscription page
/// (`POST /status-page/resources/:statusPageId/:subscriberId/:token`):
/// authenticates by subscriber manage token rather than page sign-in so
/// subscribers on private status pages can choose resources (#14445 Finding 5).
async fn status_page_subscriber_resources(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    let _sub =
        status_page_subscribers::verify_subscriber_token(&state, &page.id, &subscriber_id, &token)
            .await?;
    let items = load_subscribable_resources(&state, &page.id).await?;
    let payload = entity_array_response(items);
    let mut headers = HeaderMap::new();
    insert_no_cache_headers(&mut headers);
    Ok((StatusCode::OK, headers, Json(payload)).into_response())
}

fn parse_uptime_date_param(raw: Option<&Value>) -> Result<Option<DateTime<Utc>>, PlatformError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let s = val
        .as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("Invalid date format.".to_string()))?;
    DateTime::parse_from_rfc3339(s)
        .map(|d| Some(d.with_timezone(&Utc)))
        .map_err(|_| PlatformError::BadData("Invalid date format.".to_string()))
}

async fn status_page_uptime(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let parsed_body: Value = if body.iter().all(|b| b.is_ascii_whitespace()) {
        json!({})
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?
    };
    let now = state.config.now();
    let end_date = parse_uptime_date_param(parsed_body.get("endDate"))?.unwrap_or(now);
    let start_date = parse_uptime_date_param(parsed_body.get("startDate"))?
        .unwrap_or_else(|| end_date - Duration::days(14));
    if start_date > end_date {
        return Err(PlatformError::BadData(
            "Start date cannot be after end date".to_string(),
        ));
    }
    let whole_days = (end_date - start_date).num_days();
    if whole_days + 1 > 90 {
        return Err(PlatformError::BadData(
            "You can only get uptime for 90 days. Please select a date range within 90 days."
                .to_string(),
        ));
    }

    if state.store.pg_pool().is_some() {
        let payload =
            status_page_content::uptime(&state, &headers, &status_page_id, start_date, end_date)
                .await?;
        return Ok(Json(payload));
    }

    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let resource_uptimes: Vec<Value> = content
        .resources
        .iter()
        .filter_map(|r| {
            let rid = r
                .get("id")
                .or_else(|| r.get("_id"))
                .and_then(Value::as_str)?;
            let name = r
                .get("displayName")
                .or_else(|| r.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            Some(json!({
                "statusPageResourceId": rid,
                "statusPageResourceName": name,
                "uptimePercent": content.uptime_percentage,
                "currentStatus": Value::Null,
                "isMonitored": true,
            }))
        })
        .collect();
    Ok(Json(json!({
        "statusPageResourceUptimes": resource_uptimes,
        "groupUptimes": [],
        "startDate": start_date.to_rfc3339(),
        "endDate": end_date.to_rfc3339(),
    })))
}

async fn status_page_domain_lookup(
    State(state): State<Arc<PlatformDomainState>>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let domain = body
        .get("domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("domain is required in request body".to_string()))?;

    let found = state.store.find_status_page(domain).await?;
    let Some(page) = found.filter(|p| {
        !p.is_archived
            && !p.is_project_blocked
            && p.domains
                .iter()
                .any(|d| d.full_domain.eq_ignore_ascii_case(domain) && d.is_cname_verified)
    }) else {
        return Err(PlatformError::BadData(
            "No status page found with this domain".to_string(),
        ));
    };
    Ok(Json(json!({ "statusPageId": page.id })))
}

/// Whether `hostname` (already normalized) is a primary application host where
/// tenant-controlled status page customizations must never cross the API
/// boundary (`StatusPageCustomizationAccess.isPrimaryStatusPageHost`).
pub fn is_primary_status_page_host(hostname: &str, configured_host: &str) -> bool {
    if matches!(hostname, "localhost" | "ingress") {
        return true;
    }
    let raw_configured = if configured_host.trim().is_empty() {
        "localhost"
    } else {
        configured_host
    };
    let Some(normalized_configured) = normalize_request_host(raw_configured) else {
        return true;
    };
    hostname == normalized_configured
}

async fn can_serve_status_page_customizations(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
) -> bool {
    if headers.get_all(header::HOST).iter().count() != 1 {
        return false;
    }
    let Some(host) = request_host(headers) else {
        return false;
    };
    if is_primary_status_page_host(&host, &state.config.host) {
        return false;
    }
    state
        .store
        .has_verified_status_page_custom_domain(status_page_id, &host)
        .await
        .unwrap_or(false)
}

fn is_status_page_open_to_everyone(page: &StatusPageMasterPageRecord) -> bool {
    !page.is_archived
        && !page.is_project_blocked
        && page.is_public_status_page
        && page
            .ip_whitelist
            .as_deref()
            .is_none_or(|list| list.trim().is_empty())
        && !page.require_sso_for_login
        && !(page.enable_master_password && page.has_master_password)
}

fn keep_owned_status_page_image<'a>(
    file_id: Option<&'a str>,
    file: Option<&'a StatusPageMasterPageImage>,
    project_id: &str,
) -> Option<(&'a str, &'a StatusPageMasterPageImage)> {
    let id = file_id.filter(|s| !s.is_empty())?;
    let img = file?;
    let owned = img
        .project_id
        .as_deref()
        .is_some_and(|owner| owner.eq_ignore_ascii_case(project_id));
    owned.then_some((id, img))
}

fn serialize_master_page_link(link: &StatusPageMasterPageLink) -> Value {
    let mut value = json!({
        "_id": link.id,
        "title": link.title,
        "link": link.link.as_ref().map(|target| json!({ "_type": "URL", "value": target })),
        "order": link.order,
    });
    if let Some(path) = &link.navigation_path {
        value["navigationPath"] = json!(path);
    }
    value
}

fn opt_str_value(value: &Option<String>) -> Value {
    match value {
        Some(s) => Value::String(s.clone()),
        None => Value::Null,
    }
}

fn build_master_page_payload(
    page: &StatusPageMasterPageRecord,
    allow_customizations: bool,
    include_image_files: bool,
) -> Value {
    let public_title = page
        .page_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let trimmed = page.name.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .map(str::to_string)
        .or_else(|| page.page_title.clone());

    let master_password_required =
        !page.is_public_status_page && page.enable_master_password && page.has_master_password;
    let magic_link_available = !page.is_public_status_page
        && !master_password_required
        && !page.require_sso_for_login
        && page.enable_magic_link_login;

    let requires_anonymous_compatible = page.is_public_status_page || master_password_required;
    let has_candidate_form = page.forms.iter().any(|form| {
        form.is_enabled
            && form.project_id.eq_ignore_ascii_case(&page.project_id)
            && !(requires_anonymous_compatible && form.require_sign_in)
    });
    let has_forms = has_candidate_form && page.project_on_forms_plan;

    let mut sp = Map::new();
    sp.insert("_id".to_string(), Value::String(page.id.clone()));
    sp.insert("slug".to_string(), opt_str_value(&page.slug));
    sp.insert(
        "logoAltText".to_string(),
        opt_str_value(&page.logo_alt_text),
    );
    sp.insert(
        "coverImageAltText".to_string(),
        opt_str_value(&page.cover_image_alt_text),
    );
    sp.insert("pageTitle".to_string(), opt_str_value(&public_title));
    sp.insert(
        "pageDescription".to_string(),
        opt_str_value(&page.page_description),
    );
    sp.insert(
        "copyrightText".to_string(),
        opt_str_value(&page.copyright_text),
    );
    sp.insert(
        "hidePoweredByOneUptimeBranding".to_string(),
        Value::Bool(page.hide_powered_by_oneuptime_branding),
    );
    sp.insert(
        "enableEmailSubscribers".to_string(),
        Value::Bool(page.enable_email_subscribers),
    );
    sp.insert(
        "enableSlackSubscribers".to_string(),
        Value::Bool(page.enable_slack_subscribers),
    );
    sp.insert(
        "enableMicrosoftTeamsSubscribers".to_string(),
        Value::Bool(page.enable_microsoft_teams_subscribers),
    );
    sp.insert(
        "enableWebhookSubscribers".to_string(),
        Value::Bool(page.enable_webhook_subscribers),
    );
    sp.insert(
        "enableSmsSubscribers".to_string(),
        Value::Bool(page.enable_sms_subscribers),
    );
    sp.insert(
        "isPublicStatusPage".to_string(),
        Value::Bool(page.is_public_status_page),
    );
    sp.insert(
        "enableMasterPassword".to_string(),
        Value::Bool(master_password_required),
    );
    sp.insert(
        "allowSubscribersToChooseResources".to_string(),
        Value::Bool(page.allow_subscribers_to_choose_resources),
    );
    sp.insert(
        "allowSubscribersToChooseIncidentCategories".to_string(),
        Value::Bool(page.allow_subscribers_to_choose_incident_categories),
    );
    sp.insert(
        "allowSubscribersToChooseEventTypes".to_string(),
        Value::Bool(page.allow_subscribers_to_choose_event_types),
    );
    sp.insert(
        "limitSubscribersToPrivateUsers".to_string(),
        Value::Bool(page.limit_subscribers_to_private_users),
    );
    sp.insert(
        "requireSsoForLogin".to_string(),
        Value::Bool(page.require_sso_for_login),
    );
    sp.insert(
        "enableMagicLinkLogin".to_string(),
        Value::Bool(magic_link_available),
    );
    sp.insert(
        "showIncidentsOnStatusPage".to_string(),
        Value::Bool(page.show_incidents_on_status_page),
    );
    sp.insert(
        "showAnnouncementsOnStatusPage".to_string(),
        Value::Bool(page.show_announcements_on_status_page),
    );
    sp.insert(
        "showScheduledMaintenanceEventsOnStatusPage".to_string(),
        Value::Bool(page.show_scheduled_maintenance_events_on_status_page),
    );
    sp.insert(
        "showSubscriberPageOnStatusPage".to_string(),
        Value::Bool(page.show_subscriber_page_on_status_page),
    );
    sp.insert(
        "defaultLanguage".to_string(),
        opt_str_value(&page.default_language),
    );
    sp.insert(
        "enabledLanguages".to_string(),
        page.enabled_languages.clone().unwrap_or(Value::Null),
    );
    sp.insert("theme".to_string(), opt_str_value(&page.theme));
    sp.insert("visualTheme".to_string(), opt_str_value(&page.visual_theme));

    if allow_customizations {
        sp.insert("customCSS".to_string(), opt_str_value(&page.custom_css));
        sp.insert(
            "customJavaScript".to_string(),
            opt_str_value(&page.custom_javascript),
        );
        sp.insert("headerHTML".to_string(), opt_str_value(&page.header_html));
        sp.insert("footerHTML".to_string(), opt_str_value(&page.footer_html));
    }

    let mut response = Map::new();
    for (id_key, rel_key, url_key, route_segment, file_id, file) in [
        (
            "logoFileId",
            "logoFile",
            "logoUrl",
            "logo",
            page.logo_file_id.as_deref(),
            page.logo_file.as_ref(),
        ),
        (
            "darkThemeLogoFileId",
            "darkThemeLogoFile",
            "darkThemeLogoUrl",
            "dark-theme-logo",
            page.dark_theme_logo_file_id.as_deref(),
            page.dark_theme_logo_file.as_ref(),
        ),
        (
            "coverImageFileId",
            "coverImageFile",
            "coverImageUrl",
            "cover-image",
            page.cover_image_file_id.as_deref(),
            page.cover_image_file.as_ref(),
        ),
        (
            "faviconFileId",
            "faviconFile",
            "faviconUrl",
            "favicon",
            page.favicon_file_id.as_deref(),
            page.favicon_file.as_ref(),
        ),
    ] {
        if let Some((owned_id, img)) = keep_owned_status_page_image(file_id, file, &page.project_id)
        {
            sp.insert(id_key.to_string(), object_id(owned_id));
            if include_image_files {
                let mut file_obj = Map::new();
                file_obj.insert("_id".to_string(), Value::String(img.id.clone()));
                file_obj.insert("name".to_string(), Value::String(img.name.clone()));
                file_obj.insert("fileType".to_string(), Value::String(img.file_type.clone()));
                if let Some(bytes) = &img.bytes {
                    file_obj.insert(
                        "file".to_string(),
                        json!({
                            "_type": "Buffer",
                            "value": {
                                "type": "Buffer",
                                "data": bytes,
                            }
                        }),
                    );
                }
                sp.insert(rel_key.to_string(), Value::Object(file_obj));
            } else {
                response.insert(
                    url_key.to_string(),
                    Value::String(format!("/status-page-api/{route_segment}/{}", page.id)),
                );
            }
        }
    }

    let footer_links: Vec<Value> = page
        .footer_links
        .iter()
        .map(serialize_master_page_link)
        .collect();
    let header_links: Vec<Value> = page
        .header_links
        .iter()
        .filter(|link| !link.is_hidden)
        .map(serialize_master_page_link)
        .collect();

    response.insert("statusPage".to_string(), Value::Object(sp));
    response.insert("footerLinks".to_string(), Value::Array(footer_links));
    response.insert("headerLinks".to_string(), Value::Array(header_links));
    response.insert("hasEnabledSSO".to_string(), json!(page.has_enabled_sso));
    response.insert("hasForms".to_string(), Value::Bool(has_forms));
    response.insert(
        "allowStatusPageCustomizations".to_string(),
        Value::Bool(allow_customizations),
    );
    Value::Object(response)
}

async fn status_page_master_page(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    if !is_uuid(&status_page_id) {
        return Err(PlatformError::BadData(format!(
            "Invalid ID format: \"{status_page_id}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
        )));
    }
    let include_image_files = method != Method::GET;
    let allow_customizations =
        can_serve_status_page_customizations(&state, &headers, &status_page_id).await;
    let Some(page) = state
        .store
        .get_status_page_master_page(&status_page_id, allow_customizations, include_image_files)
        .await?
    else {
        return Err(PlatformError::BadData(STATUS_PAGE_NOT_FOUND.to_string()));
    };
    if page.is_archived || page.is_project_blocked {
        return Err(PlatformError::BadData(STATUS_PAGE_NOT_FOUND.to_string()));
    }
    let is_open_to_everyone = is_status_page_open_to_everyone(&page);
    let mut payload = build_master_page_payload(&page, allow_customizations, include_image_files);
    payload["incidentCategories"] =
        crate::incident_categories::public_categories(&state, &page.id).await?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_open_to_everyone,
        &payload,
    ))
}

async fn status_page_master_password(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    limit_password_attempts(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::StatusPageMasterPassword,
        &PublicDashboardRateLimit::resolve_status_page_key(Some(&status_page_id)),
    )
    .await?;
    let supplied = body
        .get("password")
        .and_then(Value::as_str)
        .filter(|password| !password.is_empty())
        .ok_or_else(|| PlatformError::BadData("Master password is required.".to_string()))?;
    let page = resolve_status_page(&state, &status_page_id).await?;
    if page.is_public {
        return Err(PlatformError::BadData(
            "This status page is already visible to everyone.".to_string(),
        ));
    }
    let stored = page.master_password.as_ref().ok_or_else(|| {
        PlatformError::BadData(
            "Master password has not been configured for this status page.".to_string(),
        )
    })?;
    // `verifyHashedColumnValue`: the password against its hash and salt,
    // under the installation's encryption secret or the one before it. If it
    // matched under `previous_encryption_secret` or uses legacy/non-default
    // hash parameters (`password_needs_upgrade`), rehash and persist in-place.
    let Some(maybe_upgraded) = verify_and_upgrade_master_password(supplied, stored, &state.config)
    else {
        return Err(PlatformError::BadData(MASTER_PASSWORD_INVALID.to_string()));
    };
    if let Some(upgraded) = maybe_upgraded {
        if let Err(err) = state
            .store
            .update_status_page_master_password(&page.id, upgraded)
            .await
        {
            tracing::warn!(
                status_page_id = %page.id,
                error = %err,
                "Failed to persist upgraded status page master password hash."
            );
        }
    }
    let claims = MasterPasswordClaims {
        status_page_id: page.id.clone(),
        kind: MASTER_PASSWORD_COOKIE.to_string(),
        exp: state.config.now().timestamp() + MASTER_PASSWORD_COOKIE_MAX_AGE_SECS,
    };
    // Claims of strings and a number always serialize: signing cannot fail.
    // Signed with the installation's token key, as Node's
    // `JSONWebToken.signJsonPayload` signs it, so either release reads it.
    let token = sign_hs256_jwt(&claims, &state.config.token_signing_key).unwrap_or_default();
    // `CookieUtil.setCookie`: Secure whenever the browser is talking to
    // OneUptime over HTTPS (`RequestTransport.isHttps`), never over plain HTTP.
    let secure = if is_https_request(&headers, &state.config) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{}={token}; Max-Age={MASTER_PASSWORD_COOKIE_MAX_AGE_SECS}; Path=/; HttpOnly; SameSite=Lax{secure}",
        master_password_cookie_name(&page.id)
    );
    let cookie =
        HeaderValue::from_str(&cookie).map_err(|err| PlatformError::Internal(err.to_string()))?;
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({}))).into_response())
}

async fn status_page_sso(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    if let (Some(pool), Some(page_uuid)) = (state.store.pg_pool(), id_of(&page.id)) {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "description", "signOnURL"
               FROM "StatusPageSSO"
               WHERE "statusPageId" = $1
                 AND "isEnabled" = TRUE
                 AND "deletedAt" IS NULL
               ORDER BY "name" ASC
               LIMIT 1000"#,
        )
        .bind(page_uuid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let items: Vec<Value> = rows
            .into_iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                let id: Uuid = row.try_get("_id")?;
                let name: Option<String> = row.try_get("name")?;
                let description: Option<String> = row.try_get("description")?;
                let sign_on_url: Option<String> = row.try_get("signOnURL")?;
                let mut obj = Map::new();
                obj.insert("_id".to_string(), json!(id.to_string()));
                if let Some(n) = name {
                    obj.insert("name".to_string(), json!(n));
                }
                if let Some(d) = description {
                    obj.insert("description".to_string(), json!(d));
                }
                if let Some(url) = sign_on_url {
                    obj.insert(
                        "signOnURL".to_string(),
                        json!({ "_type": "URL", "value": url }),
                    );
                }
                Ok(Value::Object(obj))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        return Ok(Json(entity_array_response(items)));
    }
    Ok(Json(entity_array_response(page.sso_providers)))
}

async fn status_page_oidc(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    if let (Some(pool), Some(page_uuid)) = (state.store.pg_pool(), id_of(&page.id)) {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "description"
               FROM "StatusPageOIDC"
               WHERE "statusPageId" = $1
                 AND "isEnabled" = TRUE
                 AND "deletedAt" IS NULL
               ORDER BY "name" ASC
               LIMIT 1000"#,
        )
        .bind(page_uuid)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let items: Vec<Value> = rows
            .into_iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                let id: Uuid = row.try_get("_id")?;
                let name: Option<String> = row.try_get("name")?;
                let description: Option<String> = row.try_get("description")?;
                let mut obj = Map::new();
                obj.insert("_id".to_string(), json!(id.to_string()));
                if let Some(n) = name {
                    obj.insert("name".to_string(), json!(n));
                }
                if let Some(d) = description {
                    obj.insert("description".to_string(), json!(d));
                }
                Ok(Value::Object(obj))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        return Ok(Json(entity_array_response(items)));
    }
    Ok(Json(entity_array_response(page.oidc_providers)))
}

/// `StatusPageAPI`'s CNAME check, which the domain sweep reads as proof that
/// a domain points here: it passes only the token issued for the domain the
/// request was sent to, the Host header compared as sent.
async fn status_page_cname_verification(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(token): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .ok_or_else(|| PlatformError::BadData("Host not found".to_string()))?;
    state
        .store
        .find_status_page(host)
        .await?
        .filter(|page| {
            page.domains.iter().any(|domain| {
                domain.full_domain == host && domain.cname_verification_token == token
            })
        })
        .map(|_| Json(json!({})))
        .ok_or_else(|| PlatformError::BadData(CNAME_TOKEN_INVALID.to_string()))
}

/// What somebody who may not edit a record is told when they answer the people following its
/// request (`FormFollowUp.getRecordForChange`).
const MAY_NOT_EDIT_FOLLOWED_RECORD: &str = "Only people who may edit this record can reply to the people following its request, or change who follows it.";

/// Node's answer to a CNAME token that is not the domain's
/// (`FORM_CUSTOM_DOMAIN_TOKEN_MESSAGE`, and `StatusPageAPI`'s own).
const CNAME_TOKEN_INVALID: &str = "Invalid token.";

/// `StatusPageAPI`'s ACME HTTP-01 answer: the challenge kept for the token,
/// whichever host asks, as text (`Response.sendTextResponse`).
async fn status_page_acme_challenge(
    State(state): State<Arc<PlatformDomainState>>,
    Path(token): Path<String>,
) -> Result<Response, PlatformError> {
    let challenge = state
        .store
        .find_acme_challenge(&token)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Challenge not found".to_string()))?;
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        challenge,
    )
        .into_response())
}

/// Legacy `GET /api/status-page-subscriber/unsubscribe/{id}`
/// (`StatusPageSubscriberAPI`): never changes the subscriber and never
/// names its token. A subscriber that is there is sent to its page's own
/// unsubscribe page, `{status page URL}/unsubscribe/{id}`; any other link is
/// out of date, answered with a static page.
async fn legacy_status_page_unsubscribe(
    State(state): State<Arc<PlatformDomainState>>,
    Path(subscriber_id): Path<String>,
) -> Result<Response, PlatformError> {
    let subscriber = if is_uuid(&subscriber_id) {
        state.store.get_subscriber(&subscriber_id).await?
    } else {
        None
    };
    let mut headers = HeaderMap::new();
    insert_no_cache_headers(&mut headers);
    let Some(subscriber) = subscriber else {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        return Ok((
            StatusCode::NOT_FOUND,
            headers,
            OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML,
        )
            .into_response());
    };
    // The page's address is worked out from its domains alone, as Node's
    // `getStatusPageURL` does: a page deleted since still sends its reader
    // to the page's own address.
    let domains = state
        .store
        .find_status_page_domains(&subscriber.status_page_id)
        .await?;
    let target = format!(
        "{}/unsubscribe/{}",
        status_page_url(&state.config, &subscriber.status_page_id, &domains).trim_end_matches('/'),
        subscriber.id.to_lowercase()
    );
    // An encoded URL is visible ASCII only: always a header value.
    let location =
        HeaderValue::from_str(&encode_url(&target)).unwrap_or(HeaderValue::from_static("/"));
    headers.insert(header::LOCATION, location);
    Ok((StatusCode::FOUND, headers).into_response())
}

/// A URL as Express writes it into a `Location` header (the `encodeurl`
/// package): every character outside the URL's own set, and a `%` that
/// starts no escape, percent-encoded as UTF-8; escapes already there kept.
pub fn encode_url(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut out = String::with_capacity(url.len());
    for (index, character) in url.char_indices() {
        let kept = match character {
            '%' => bytes
                .get(index + 1..index + 3)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit)),
            '!' | '#'..=';' | '=' | '?'..='_' | 'a'..='z' | '|' | '~' => true,
            _ => false,
        };
        if kept {
            out.push(character);
        } else {
            let mut buffer = [0u8; 4];
            for byte in character.encode_utf8(&mut buffer).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

/// `ObjectID.isValidUUID`: 8-4-4-4-12 hex digits, either case.
pub(crate) fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Node's `Response.setNoCacheHeaders`.
pub(crate) fn insert_no_cache_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
}

/// The domain a page is linked by, if any (`UsableCustomDomain.pick`): one
/// whose certificate is in, else one with its own certificate whose name
/// points here, else - where this server orders no certificates itself -
/// one whose name points here.
pub fn usable_custom_domain(
    domains: &[StatusPageDomainRecord],
    issues_free_certificates: bool,
) -> Option<&StatusPageDomainRecord> {
    let named: Vec<&StatusPageDomainRecord> = domains
        .iter()
        .filter(|domain| !domain.full_domain.is_empty())
        .collect();
    named
        .iter()
        .find(|domain| domain.is_ssl_provisioned)
        .or_else(|| {
            named
                .iter()
                .find(|domain| domain.is_custom_certificate && domain.is_cname_verified)
        })
        .or_else(|| {
            (!issues_free_certificates)
                .then(|| named.iter().find(|domain| domain.is_cname_verified))
                .flatten()
        })
        .copied()
}

/// The address a status page is reached at (`StatusPageService.getStatusPageURL`):
/// its usable custom domain - over HTTPS when it has a certificate, else as
/// the installation is served - or the installation's own
/// `/status-page/{id}`.
pub fn status_page_url(
    config: &PlatformConfig,
    status_page_id: &str,
    domains: &[StatusPageDomainRecord],
) -> String {
    let protocol = if config.http_protocol.eq_ignore_ascii_case("https") {
        "https://"
    } else {
        "http://"
    };
    match usable_custom_domain(domains, config.issues_free_custom_domain_certificates) {
        Some(domain) => {
            let protocol = if domain.is_ssl_provisioned || domain.is_custom_certificate {
                "https://"
            } else {
                protocol
            };
            format!("{protocol}{}", domain.full_domain)
        }
        None => format!("{protocol}{}/status-page/{status_page_id}", config.host),
    }
}

/// `GET /status-page-announcement/attachment/{projectId}/{announcementId}/{fileId}`
/// (`StatusPageAnnouncementAPI.getAttachment`): a file of an announcement
/// the caller can read, uploaded in its project.
async fn announcement_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(ids): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    record_attachment(
        &state,
        &headers,
        ids,
        AttachmentOwner::StatusPageAnnouncement,
        "StatusPageAnnouncement",
    )
    .await
}

/// A file of a record the caller reads in `project_id`, uploaded in that
/// project; one they cannot read is not there (Node's project attachment routes).
async fn record_attachment(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    (project_id, holder_id, file_id): (String, String, String),
    owner: AttachmentOwner,
    table: &str,
) -> Result<Response, PlatformError> {
    // The caller is told apart first (`UserMiddleware`), which refuses a
    // project ID that is not one.
    if !caller_reads_in_project(headers, &project_id, table)? {
        return Err(attachment_not_found());
    }
    if !is_uuid(&holder_id) || !is_uuid(&file_id) {
        return Err(attachment_not_found());
    }
    let holder = state
        .store
        .find_attachment_holder(owner, &holder_id)
        .await?
        .filter(|holder| holder.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(attachment_not_found)?;
    let file = project_attachment(state, &holder, &file_id, &holder.project_id)
        .await?
        .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, headers))
}

// ============================================================================
// Embedded Forms on Status Page Handlers
// ============================================================================

/// One of a status page's forms, open on that page to a visitor who may read the page.
struct EmbeddedForm {
    form: FormRecord,
    status_page_id: String,
    /// The address of the private user signed in to the page, when one is.
    reader: Option<String>,
}

impl EmbeddedForm {
    fn page(&self) -> FormPage<'_> {
        FormPage::StatusPage {
            id: &self.status_page_id,
            reader: self.reader.as_deref(),
        }
    }
}

/// The forms a status page shows its visitor, and the visitor's own requests on them
/// (`StatusPageForms.listFormsAndRequests`): those that are on, of the page's project, open
/// to the visitor's address, and - where one asks for a sign-in - only to the page's signed
/// in private users.
async fn status_page_list_forms(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    let no_form = FormRateLimit::resolve_form_key(None);
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &no_form).await?;
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let reader = signed_in_status_page_reader(&state, &headers, &page.id).await?;
    let reader = parse_follow_up_email(reader.as_deref());
    let mut forms = Vec::new();
    let mut requests: Vec<(String, Value)> = Vec::new();
    let mut includes_shared_requests = false;
    for form_id in &page.embedded_form_ids {
        let Some(form) = state.store.get_form(form_id).await? else {
            continue;
        };
        if !form.is_enabled
            || !form.project_id.eq_ignore_ascii_case(&page.project_id)
            || (form.require_sign_in && reader.is_none())
            || !ip_allowlist_allows(&form.ip_allowlist, headers.client_ip())
        {
            continue;
        }
        let settings = state.store.get_form_security_settings(&form.id).await?;
        let name = form.title.trim();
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
        if let Some(reader) = reader.as_deref().filter(|_| settings.enable_follow_ups) {
            includes_shared_requests |= settings.allow_signed_in_visitors_to_see_all_requests;
            for (last_activity, mut request) in
                requests_of_visitor(&state, &form, settings, reader).await?
            {
                request.insert("formId".to_string(), json!(form.id));
                request.insert("formName".to_string(), json!(name));
                requests.push((last_activity, Value::Object(request)));
            }
        }
    }
    requests.sort_by(|a, b| b.0.cmp(&a.0));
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
    Ok(no_cache_json_response(Value::Object(answer)))
}

/// A form of a status page its visitor may read (`StatusPageForms.resolveAttachedForm`): on,
/// of the page's project, and open to the visitor as the form's own page would be - to their
/// address, and where the form asks for a sign-in, to the page's signed in private users.
async fn resolve_embedded_form(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    status_page_id: &str,
    form_id: &str,
) -> Result<EmbeddedForm, PlatformError> {
    let page = resolve_readable_status_page(state, headers, status_page_id).await?;
    let reader = signed_in_status_page_reader(state, headers, &page.id).await?;
    let attached = page
        .embedded_form_ids
        .iter()
        .find(|id| id.eq_ignore_ascii_case(form_id));
    let form = match attached {
        Some(id) => state.store.get_form(id).await?,
        None => None,
    }
    .filter(|form| form.is_enabled && form.project_id.eq_ignore_ascii_case(&page.project_id))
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

/// Counts a request to a status page's form under that form, as on the form's own page
/// (`FormRateLimitFormSource.FormId`).
async fn limit_embedded_form(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    bucket: FormRateLimitBucket,
    form_id: &str,
) -> Result<(), PlatformError> {
    let form_key = FormRateLimit::resolve_form_key(Some(form_id));
    enforce_form_rate_limit(state, headers, bucket, &form_key).await
}

/// The JSON a status page's form is sent.
fn embedded_form_payload(headers: &HeaderMap, body: &Bytes) -> Result<Value, PlatformError> {
    require_json_content_type(headers)?;
    serde_json::from_slice(body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))
}

async fn status_page_get_form(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Read, &form_id).await?;
    let embedded = resolve_embedded_form(&state, &headers, &status_page_id, &form_id).await?;
    let inputs = pg_load_form_build_inputs(state.store.pg_pool(), &embedded.form).await?;
    let built = build_public_form(&embedded.form, &inputs, state.config.captcha.is_enabled());
    Ok(no_cache_json_response(built.public_json))
}

async fn status_page_submit_form(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Submit, &form_id).await?;
    let embedded = resolve_embedded_form(&state, &headers, &status_page_id, &form_id).await?;
    submit_form_core(&state, &embedded.form, &headers, &payload, embedded.page()).await
}

async fn status_page_form_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Read, &form_id).await?;
    let embedded = resolve_embedded_form(&state, &headers, &status_page_id, &form_id).await?;
    handle_public_follow_up_get(&state, &embedded.form, &headers, &payload, embedded.page()).await
}

async fn status_page_form_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Submit, &form_id).await?;
    let embedded = resolve_embedded_form(&state, &headers, &status_page_id, &form_id).await?;
    handle_public_follow_up_reply(&state, &embedded.form, &headers, &payload, embedded.page()).await
}

async fn status_page_form_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Submit, &form_id).await?;
    let embedded = resolve_embedded_form(&state, &headers, &status_page_id, &form_id).await?;
    handle_public_follow_up_add_person(&state, &embedded.form, &headers, &payload, embedded.page())
        .await
}

async fn status_page_form_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let payload = embedded_form_payload(&headers, &body)?;
    limit_embedded_form(&state, &headers, FormRateLimitBucket::Submit, &form_id).await?;
    let embedded = resolve_embedded_form(&state, &headers, &status_page_id, &form_id).await?;
    handle_public_follow_up_stop(&state, &embedded.form, &headers, &payload, embedded.page()).await
}

// ============================================================================
// Scheduled Maintenance Handlers
// ============================================================================

async fn maintenance_public_note_attachment(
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

async fn maintenance_internal_note_attachment(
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

fn extract_host_without_port(headers: &HeaderMap) -> String {
    let raw = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    raw.split(':').next().unwrap_or(raw).trim().to_string()
}

fn guard_form_same_origin(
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

fn require_form_page_header(headers: &HeaderMap) -> Result<(), PlatformError> {
    if !SameOriginRequest::has_page_script_header(headers, FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE)
    {
        return Err(PlatformError::Forbidden(
            "This form can only be used from its own page.".to_string(),
        ));
    }
    Ok(())
}

fn require_json_content_type(headers: &HeaderMap) -> Result<(), PlatformError> {
    if !SameOriginRequest::is_json_content_type(headers) {
        return Err(PlatformError::BadData(
            FORM_SUBMISSION_BODY_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

fn no_cache_json_response(value: Value) -> Response {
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

async fn enforce_form_rate_limit(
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

async fn resolve_public_form(
    state: &PlatformDomainState,
    share_key: &str,
    headers: &RequestHeaders,
) -> Result<FormRecord, PlatformError> {
    let form = state
        .store
        .find_form_by_share_key(share_key)
        .await?
        .filter(|f| f.is_enabled)
        .ok_or_else(|| PlatformError::NotFound(FORM_NOT_AVAILABLE.to_string()))?;
    check_form_ip_allowlist(&form, headers)?;
    Ok(form)
}

async fn resolve_custom_domain_form(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
) -> Result<FormRecord, PlatformError> {
    let host = extract_host_without_port(headers);
    let form = state
        .store
        .find_form_by_custom_domain(&host)
        .await?
        .filter(|f| f.is_enabled)
        .ok_or_else(|| PlatformError::NotFound(FORM_NOT_AVAILABLE.to_string()))?;
    check_form_ip_allowlist(&form, headers)?;
    Ok(form)
}

fn check_form_ip_allowlist(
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
const FOLLOW_UP_TOKEN_PLACEHOLDER: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// `FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH`: max characters in a follow-up reply message.
const FORM_FOLLOW_UP_MESSAGE_MAX_LENGTH: usize = 10_000;

/// `FORM_FOLLOW_UP_EMAIL_MAX_LENGTH`: max characters in a follow-up email address.
const FORM_FOLLOW_UP_EMAIL_MAX_LENGTH: usize = 100;

/// `FORM_CAPTCHA_TOKEN_MAX_LENGTH`.
const FORM_CAPTCHA_TOKEN_MAX_LENGTH: usize = 4096;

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
fn parse_follow_up_email(raw: Option<&str>) -> Option<String> {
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

fn non_empty_claim(claims: &Value, key: &str) -> bool {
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
async fn find_signed_in_form_session(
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
enum FormPage<'a> {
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
    /// The status page the form is open on, if it is open on one.
    const fn status_page_id(self) -> Option<&'a str> {
        match self {
            Self::Own => None,
            Self::StatusPage { id, .. } => Some(id),
        }
    }
}

/// The address the form's visitor is signed in with (`verifiedVisitorEmail`), `None` when no
/// one is.
async fn signed_in_form_visitor(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    settings: FormSecuritySettings,
    page: FormPage<'_>,
) -> Result<Option<String>, PlatformError> {
    match page {
        FormPage::StatusPage { reader, .. } => Ok(parse_follow_up_email(reader)),
        FormPage::Own => Ok(find_signed_in_form_session(state, form, headers, settings)
            .await?
            .map(|session| session.email)),
    }
}

async fn require_signed_in_form_session(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
) -> Result<ActiveFormPrivateUserSession, PlatformError> {
    let settings = state.store.get_form_security_settings(&form.id).await?;
    find_signed_in_form_session(state, form, headers, settings)
        .await?
        .ok_or_else(|| PlatformError::NotAuthenticated(FORM_SIGN_IN_REQUIRED_MESSAGE.to_string()))
}

async fn form_sign_in_state_response(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
) -> Result<Json<Value>, PlatformError> {
    if !form.require_sign_in {
        return Ok(Json(json!({
            "requireSignIn": false,
            "isSignedIn": false,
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
    })))
}

async fn form_public_sign_in_state(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    form_sign_in_state_response(&state, &form, &headers).await
}

async fn form_public_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
) -> Result<Response, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_form_page_header(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    if form.require_sign_in {
        require_signed_in_form_session(&state, &form, &headers).await?;
    }
    let inputs = pg_load_form_build_inputs(state.store.pg_pool(), &form).await?;
    let built = build_public_form(&form, &inputs, state.config.captcha.is_enabled());
    Ok(no_cache_json_response(built.public_json))
}

async fn form_public_submit(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    submit_form_core(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_public_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_get(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_public_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_reply(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_public_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_add_person(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_public_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_stop(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_public_follow_up_mine(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    handle_public_follow_up_mine(&state, &form, &headers).await
}

async fn form_custom_domain_sign_in_state(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    form_sign_in_state_response(&state, &form, &headers).await
}

async fn form_custom_domain_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Response, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_form_page_header(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    if form.require_sign_in {
        require_signed_in_form_session(&state, &form, &headers).await?;
    }
    let inputs = pg_load_form_build_inputs(state.store.pg_pool(), &form).await?;
    let built = build_public_form(&form, &inputs, state.config.captcha.is_enabled());
    Ok(no_cache_json_response(built.public_json))
}

async fn form_custom_domain_submit(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    submit_form_core(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_custom_domain_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_get(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_custom_domain_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_reply(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_custom_domain_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_add_person(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_custom_domain_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Submit, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    handle_public_follow_up_stop(&state, &form, &headers, &payload, FormPage::Own).await
}

async fn form_custom_domain_follow_up_mine(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    handle_public_follow_up_mine(&state, &form, &headers).await
}

/// `FormAPI`'s CNAME check (`FormDomainService.isVerificationTokenOfDomain`):
/// it passes only the token issued for the form domain the request was sent
/// to, both read in lower case, the token as a UUID and the host without its
/// port or a final dot.
async fn form_custom_domain_cname_verification(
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
    form.filter(|form| form.cname_verification_token.as_deref() == Some(token.as_str()))
        .map(|_| Json(json!({})))
        .ok_or_else(|| PlatformError::BadData(CNAME_TOKEN_INVALID.to_string()))
}

/// Builds the standalone public URL of a form (`FormService.getPublicFormUrl`),
/// preferring its verified custom domain over `/accounts/form/{shareKey}`.
fn build_public_form_url(config: &PlatformConfig, form: &FormRecord) -> String {
    let protocol = if config.http_protocol.eq_ignore_ascii_case("https") {
        "https://"
    } else {
        "http://"
    };
    if let Some(domain) = form
        .custom_domain
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        format!("https://{domain}")
    } else {
        format!("{protocol}{}/accounts/form/{}", config.host, form.share_key)
    }
}

/// Builds the public follow-up URL emailed to a follower (`FormFollowUp.getLinkWithContext`).
fn build_form_follow_up_url(
    config: &PlatformConfig,
    form: &FormRecord,
    submission_id: &str,
    follower_id: &str,
    access_token: &str,
) -> String {
    let base = build_public_form_url(config, form);
    let sep = if base.contains('?') { '&' } else { '?' };
    if form.require_sign_in {
        format!("{base}{sep}request={submission_id}")
    } else {
        let cred = format_follow_up_credential(follower_id, access_token);
        format!("{base}{sep}followUp={cred}")
    }
}

async fn send_form_follow_up_email(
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
async fn dispatch_form_submission_webhook(webhook_url: &str, payload: &Value) {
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

async fn submit_form_core(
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
        let Some(data_val) = payload.get("data").filter(|v| v.is_object()) else {
            return Err(PlatformError::BadData(
                FORM_SUBMISSION_BODY_MESSAGE.to_string(),
            ));
        };

        if state.config.captcha.is_enabled() {
            state
                .config
                .captcha
                .verify(captcha_token, headers.client_ip())
                .await
                .map_err(|err| PlatformError::BadData(err.to_string()))?;
        }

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

        // Per-form hourly ceiling (`FormRateLimit.reserveFormSubmission`), checked
        // only after every validation passes so invalid requests never consume the
        // form's shared submission allowance.
        match state
            .form_rate_limit
            .reserve_form_submission(Some(&form.share_key))
            .await
        {
            RateLimitDecision::Allowed => {}
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                ..
            } => {
                return Err(PlatformError::TooManyRequests {
                    message: "This form has reached its submission limit for now. Please try again later."
                        .to_string(),
                    retry_after_secs: retry_after_seconds.max(1),
                });
            }
            RateLimitDecision::CounterUnavailable => {
                return Err(PlatformError::ServiceUnavailable {
                    message:
                        "Submissions cannot be accepted right now. Please try again in a few minutes."
                            .to_string(),
                    retry_after_secs: None,
                });
            }
        }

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

        // Best-effort audit, workflow trigger, and post-submission webhook.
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

        let follow_up_email = if form.require_sign_in {
            verified_email.clone()
        } else {
            verified_email
                .clone()
                .or_else(|| parse_follow_up_email(sorted.submitter_email.as_deref()))
        };

        let mut follow_up_json: Option<Value> = None;
        if settings.enable_follow_ups && form.enable_follow_ups {
            if let Some(email) = follow_up_email {
                let follower_id = Uuid::new_v4();
                let access_token =
                    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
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

                follow_up_json = if form.require_sign_in || verified_email.is_some() {
                    Some(json!({
                        "submissionId": created.submission_id,
                        "emailedTo": email,
                    }))
                } else {
                    Some(json!({
                        "credential": format_follow_up_credential(
                            &follower_id.to_string(),
                            &access_token,
                        ),
                        "emailedTo": email,
                    }))
                };
            }
        }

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
        return Ok(Json(Value::Object(resp)));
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

    let record_type = payload
        .get("recordType")
        .and_then(Value::as_str)
        .unwrap_or("incident")
        .to_string();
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
const FORM_FOLLOW_UP_NOT_AVAILABLE: &str = "This request is not available. The link may be out of date, or you may no longer be following it.";

/// `FORM_FOLLOW_UP_BODY_MESSAGE`.
const FORM_FOLLOW_UP_BODY_MESSAGE: &str =
    "The request must be a JSON object that says which request it is about.";

struct FollowUpAccess {
    credential: Option<String>,
    submission_id: Option<String>,
}

struct VerifiedFollowUpReader {
    detail: FormFollowUpDetail,
    follower: Option<FormFollowerRecord>,
    signed_in_as: Option<String>,
    is_following: bool,
}

fn read_follow_up_access(payload: &Value) -> Result<FollowUpAccess, PlatformError> {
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
async fn find_follow_up_reader(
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

fn build_public_follow_up_view(form: &FormRecord, reader: &VerifiedFollowUpReader) -> Value {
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

async fn handle_public_follow_up_get(
    state: &PlatformDomainState,
    form: &FormRecord,
    headers: &HeaderMap,
    payload: &Value,
    page: FormPage<'_>,
) -> Result<Json<Value>, PlatformError> {
    let reader = find_follow_up_reader(state, form, headers, payload, page).await?;
    Ok(Json(build_public_follow_up_view(form, &reader)))
}

async fn handle_public_follow_up_reply(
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

fn platform_error_from_message_limit(error: MessageLimitError) -> PlatformError {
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

async fn handle_public_follow_up_add_person(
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

async fn handle_public_follow_up_stop(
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

async fn handle_public_follow_up_mine(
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
async fn requests_of_visitor(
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

fn follow_up_record_not_found() -> PlatformError {
    PlatformError::NotFound("Follow-up record not found.".to_string())
}

/// What a caller does with the follow-up of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FollowUpUse {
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
async fn staff_follow_up_record(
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

async fn staff_follow_up_get(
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
fn form_follow_up_record_products(record_type: &str) -> Vec<ProductKey> {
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

async fn staff_follow_up_reply(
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

async fn staff_follow_up_add_person(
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

async fn staff_follow_up_remove_person(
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
