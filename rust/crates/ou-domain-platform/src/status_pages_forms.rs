//! Wave 5: `StatusPageAPI`, `StatusPageSubscriberAPI`, `StatusPageAnnouncementAPI`,
//! Status Page RSS & `/llms.txt`, `ScheduledMaintenanceAPI` (forward-only stages &
//! batched monitor pause/release), `FormAPI` (share-key & custom-domain public routes,
//! foreign-page origin guard, JSON body enforcement, separate read/submit rate limits),
//! and `FormFollowUpRecordAPI`.

use crate::state::{
    FormFollowUpRecord, FormRecord, MaintenanceStage, MaintenanceTimelineRow, PlatformDomainState,
    ScheduledMaintenanceRecord, StatusPageRecord, StatusPageSubscriberRecord,
};
use crate::{
    assert_authenticated_project_principal, assert_can_write, caller_reads_in_project,
    ip_allowlist_allows, PlatformError, RequestHeaders,
};

/// A project attachment that is not there, or not the reader's (Node's words).
const ATTACHMENT_NOT_FOUND: &str = "Attachment not found";
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use ou_base_api::extract_cookie_value;
use ou_crypto::{sign_hs256_jwt, timing_safe_equal, verify_hs256_jwt};
use ou_security::{FormRateLimit, FormRateLimitBucket, RateLimitDecision, SameOriginRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Constants
// ============================================================================

/// Exact static HTML returned by legacy `GET /status-page-subscriber/unsubscribe/:id`
/// when the subscriber ID is invalid or unknown (never echoes request input).
pub const OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML: &str = "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\" /><meta name=\"robots\" content=\"noindex\" /><meta name=\"referrer\" content=\"no-referrer\" /><title>Unsubscribe link out of date</title></head><body><p>This unsubscribe link is out of date. To unsubscribe, use the unsubscribe link at the bottom of a recent message from the status page.</p></body></html>";

/// Monitors paused per batch when a scheduled maintenance enters `Ongoing`.
pub const MONITORS_PAUSED_PER_WRITE: usize = 1000;
/// Monitors released per batch when a scheduled maintenance enters `Ended` / `Resolved`.
pub const MONITORS_RELEASED_AT_ONCE: usize = 8;

/// Header required on public form GET reads (`FormPublic.ts`).
pub const FORM_PAGE_HEADER: &str = "x-oneuptime-form";
/// Required value for `FORM_PAGE_HEADER`.
pub const FORM_PAGE_HEADER_VALUE: &str = "1";

// ============================================================================
// Pure Engines: Scheduled Maintenance State Machine & RSS / llms.txt Rendering
// ============================================================================

/// Outcome of transitioning a `ScheduledMaintenanceRecord` to a target stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceTransitionOutcome {
    /// Updated scheduled maintenance record.
    pub record: ScheduledMaintenanceRecord,
    /// Batches of monitor IDs paused (chunked at `MONITORS_PAUSED_PER_WRITE = 1000`).
    pub pause_batches: Vec<Vec<String>>,
    /// Batches of monitor IDs released (chunked at `MONITORS_RELEASED_AT_ONCE = 8`),
    /// excluding any monitor still held by another overlapping ongoing maintenance.
    pub release_batches: Vec<Vec<String>>,
}

/// Validates and applies a forward-only scheduled maintenance stage transition,
/// computing monitor pause/release batches while respecting overlapping ongoing maintenances.
pub fn transition_scheduled_maintenance(
    state: &PlatformDomainState,
    mut record: ScheduledMaintenanceRecord,
    target_stage: MaintenanceStage,
    target_state_name: String,
    other_project_maintenances: &[ScheduledMaintenanceRecord],
) -> Result<MaintenanceTransitionOutcome, PlatformError> {
    if target_stage == record.current_stage {
        return Err(PlatformError::BadData(
            "Scheduled Maintenance state cannot be same as previous state.".to_string(),
        ));
    }
    if target_stage < record.current_stage {
        return Err(PlatformError::BadData(format!(
            "Scheduled Maintenance cannot transition to {} from {} because {} is before {}.",
            target_state_name,
            record.current_state_name,
            target_state_name,
            record.current_state_name
        )));
    }

    let now = state.config.now();
    if let Some(last) = record.timeline.last_mut() {
        if last.ends_at.is_none() {
            last.ends_at = Some(now);
        }
    }
    record.timeline.push(MaintenanceTimelineRow {
        stage: target_stage,
        state_name: target_state_name.clone(),
        starts_at: now,
        ends_at: None,
    });

    let prev_stage = record.current_stage;
    record.current_stage = target_stage;
    record.current_state_name = target_state_name;
    record.updated_at = now;

    let mut pause_batches = Vec::new();
    let mut release_batches = Vec::new();

    if target_stage == MaintenanceStage::Ongoing && prev_stage < MaintenanceStage::Ongoing {
        for chunk in record.monitor_ids.chunks(MONITORS_PAUSED_PER_WRITE) {
            pause_batches.push(chunk.to_vec());
        }
    } else if matches!(
        target_stage,
        MaintenanceStage::Ended | MaintenanceStage::Resolved
    ) && prev_stage < MaintenanceStage::Ended
    {
        // Collect monitors still held by ANY other active ongoing maintenance in the project.
        let held_by_others: HashSet<&str> = other_project_maintenances
            .iter()
            .filter(|m| m.id != record.id && m.current_stage == MaintenanceStage::Ongoing)
            .flat_map(|m| m.monitor_ids.iter().map(String::as_str))
            .collect();

        let releasable: Vec<String> = record
            .monitor_ids
            .iter()
            .filter(|mid| !held_by_others.contains(mid.as_str()))
            .cloned()
            .collect();

        for chunk in releasable.chunks(MONITORS_RELEASED_AT_ONCE) {
            release_batches.push(chunk.to_vec());
        }
    }

    Ok(MaintenanceTransitionOutcome {
        record,
        pause_batches,
        release_batches,
    })
}

/// Escapes XML special characters for RSS 2.0 feeds and SVG badges.
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Renders an RSS 2.0 XML document for a public Status Page.
pub fn render_status_page_rss(page: &StatusPageRecord) -> String {
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<rss version=\"2.0\">\n<channel>\n");
    xml.push_str(&format!("<title>{}</title>\n", escape_xml(&page.name)));
    xml.push_str(&format!("<link>{}</link>\n", escape_xml(&page.base_url)));
    xml.push_str(&format!(
        "<description>{}</description>\n",
        escape_xml(&page.description)
    ));

    for inc in &page.incidents {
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

    for ann in &page.announcements {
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
            "/status-page/incident-public-note/attachment/{statusPageId}/{noteId}/{fileId}",
            get(status_page_attachment),
        )
        .route(
            "/status-page/incident-episode-public-note/attachment/{statusPageId}/{noteId}/{fileId}",
            get(status_page_attachment),
        )
        .route(
            "/status-page/incident/postmortem/attachment/{statusPageId}/{incidentId}/{fileId}",
            get(status_page_attachment),
        )
        .route(
            "/status-page/scheduled-maintenance-public-note/attachment/{statusPageId}/{noteId}/{fileId}",
            get(status_page_attachment),
        )
        .route(
            "/status-page/status-page-announcement/attachment/{statusPageId}/{announcementId}/{fileId}",
            get(status_page_attachment),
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
            get(status_page_announcements).post(status_page_announcements),
        )
        .route(
            "/status-page/announcements/{statusPageIdOrDomain}/{announcementId}",
            get(status_page_announcement_item).post(status_page_announcement_item),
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
            get(status_page_custom_domain_readiness).post(status_page_custom_domain_readiness),
        )
        .route(
            "/status-page/.well-known/acme-challenge/{token}",
            get(status_page_acme_challenge),
        )
        .route(
            "/status-page/listing-monitors",
            post(status_page_listing_monitors),
        )
        .route(
            "/status-page/test-email-report",
            post(status_page_test_email_report),
        )
        // -- StatusPage Subscribers --
        .route(
            "/status-page/subscribe/{statusPageId}",
            post(status_page_subscribe),
        )
        .route(
            "/status-page/manage-subscription/{statusPageId}",
            post(status_page_manage_subscription),
        )
        .route(
            "/status-page/confirm-subscription/{statusPageSubscriberId}",
            get(status_page_confirm_subscription),
        )
        .route(
            "/status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}",
            get(status_page_unsubscribe).post(status_page_unsubscribe),
        )
        .route(
            "/status-page/update-subscription/{statusPageId}/{subscriberId}/{token}",
            put(status_page_update_subscription),
        )
        .route(
            "/status-page/get-subscription/{statusPageId}/{subscriberId}/{token}",
            post(status_page_get_subscription),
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
            post(announcement_reach),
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
        .route(
            "/scheduled-maintenance/generate-note-from-ai/{scheduledMaintenanceId}",
            post(maintenance_generate_note_from_ai),
        )
        .route(
            "/scheduled-maintenance/public-note-reach",
            post(maintenance_public_note_reach),
        )
        .route("/scheduled-maintenance/reach", post(maintenance_reach))
        .route(
            "/scheduled-maintenance/{scheduledMaintenanceId}/transition",
            post(maintenance_transition_handler),
        )
        .route(
            "/scheduled-maintenance-template/reach",
            post(maintenance_template_reach),
        )
        .route(
            "/scheduled-maintenance-external-calendar/{id}/read-now",
            post(maintenance_external_calendar_read_now),
        )
        .route(
            "/scheduled-maintenance-public-note/attachment/{projectId}/{noteId}/{fileId}",
            get(maintenance_public_note_attachment),
        )
        .route(
            "/scheduled-maintenance-internal-note/attachment/{projectId}/{noteId}/{fileId}",
            get(maintenance_internal_note_attachment),
        )
        .route(
            "/scheduled-maintenance-public-note/{noteId}/approve",
            post(maintenance_note_approve),
        )
        .route(
            "/scheduled-maintenance-public-note/{noteId}/reject",
            post(maintenance_note_reject),
        )
        .route(
            "/scheduled-maintenance-public-note/{noteId}/resubmit",
            post(maintenance_note_resubmit),
        )
        .route(
            "/scheduled-maintenance-public-note/{noteId}/discard-edit",
            post(maintenance_note_discard_edit),
        )
        .route(
            "/scheduled-maintenance-public-note/approval/notes",
            post(maintenance_note_approval_notes),
        )
        .route(
            "/scheduled-maintenance-public-note/approval/policy",
            post(maintenance_note_approval_policy),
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

async fn resolve_status_page(
    state: &PlatformDomainState,
    id_or_domain: &str,
) -> Result<StatusPageRecord, PlatformError> {
    let page = state
        .store
        .find_status_page(id_or_domain)
        .await
        .ok_or_else(|| PlatformError::NotFound("Status Page not found.".to_string()))?;
    if page.is_archived {
        return Err(PlatformError::NotFound(
            "Status Page not found.".to_string(),
        ));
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
            verify_hs256_jwt::<MasterPasswordClaims>(&token, &state.config.encryption_secret).ok()
        })
        .is_some_and(|claims| {
            claims.status_page_id == status_page_id
                && claims.kind == MASTER_PASSWORD_COOKIE
                && claims.exp > state.config.now().timestamp()
        })
}

/// A status page its caller may read (`StatusPageService.hasReadAccess`):
/// one that is there and not archived, and public, or private with its master
/// password's cookie. A private page refuses everyone else: private users'
/// sessions are not held here yet.
async fn resolve_readable_status_page(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    id_or_domain: &str,
) -> Result<StatusPageRecord, PlatformError> {
    let page = resolve_status_page(state, id_or_domain).await?;
    if page.is_public {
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

async fn status_page_rss_by_host(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let host = extract_host_without_port(&headers);
    match state.store.find_status_page(&host).await {
        Some(page) if page.is_public && !page.is_archived => rss_response(&page),
        _ => public_page_not_found_response(),
    }
}

async fn status_page_rss_by_id(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Response {
    match state.store.find_status_page(&status_page_id).await {
        Some(page) if page.is_public && !page.is_archived => rss_response(&page),
        _ => public_page_not_found_response(),
    }
}

fn rss_response(page: &StatusPageRecord) -> Response {
    let body = render_status_page_rss(page);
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
    (StatusCode::OK, headers, body).into_response()
}

async fn status_page_llms_by_id(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Response {
    match state.store.find_status_page(&status_page_id).await {
        Some(page) if page.is_public && !page.is_archived => {
            status_page_llms_txt_response(&page, &headers, true)
        }
        _ => status_page_llms_not_found_response(),
    }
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

async fn status_page_seo(
    State(state): State<Arc<PlatformDomainState>>,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_status_page(&state, &id_or_domain).await?;
    Ok(Json(json!({
        "id": page.id,
        "title": page.name,
        "description": page.description,
        "isPublic": page.is_public,
        "isSearchEngineIndexingEnabled": page.is_search_engine_indexing_enabled,
    })))
}

async fn status_page_asset_inner(
    state: &PlatformDomainState,
    id_or_domain: &str,
    asset_key: &str,
    content_type: &'static str,
) -> Result<Response, PlatformError> {
    let page = resolve_status_page(state, id_or_domain).await?;
    let bytes = page
        .assets
        .get(asset_key)
        .cloned()
        .ok_or_else(|| PlatformError::NotFound(format!("Asset {asset_key} not found.")))?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, HeaderValue::from_static(content_type))],
        bytes,
    )
        .into_response())
}

async fn status_page_favicon(
    State(state): State<Arc<PlatformDomainState>>,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(&state, &id_or_domain, "favicon", "image/x-icon").await
}

async fn status_page_logo(
    State(state): State<Arc<PlatformDomainState>>,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(&state, &id_or_domain, "logo", "image/png").await
}

async fn status_page_dark_logo(
    State(state): State<Arc<PlatformDomainState>>,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(&state, &id_or_domain, "dark-theme-logo", "image/png").await
}

async fn status_page_cover_image(
    State(state): State<Arc<PlatformDomainState>>,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(&state, &id_or_domain, "cover-image", "image/png").await
}

async fn status_page_badge(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"220\" height=\"20\"><text x=\"6\" y=\"14\">{}: {}</text></svg>",
        escape_xml(&page.name),
        escape_xml(&page.overall_status)
    );
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("image/svg+xml; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        svg,
    )
        .into_response())
}

async fn status_page_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path((status_page_id, parent_id, file_id)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let key = format!("{parent_id}:{file_id}");
    let bytes = page
        .assets
        .get(&key)
        .or_else(|| page.assets.get(&file_id))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Attachment not found.".to_string()))?;
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn status_page_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    Ok(Json(json!({
        "statusPage": {
            "id": page.id,
            "name": page.name,
            "description": page.description,
            "isPublic": page.is_public,
            "overallStatus": page.overall_status,
            "uptimePercentage": page.uptime_percentage,
        },
        "resources": page.resources,
        "incidents": page.incidents,
        "episodes": page.episodes,
        "scheduledMaintenanceEvents": page.scheduled_maintenances,
        "announcements": page.announcements,
    })))
}

async fn status_page_summary(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    Ok(Json(json!({
        "statusPageId": page.id,
        "name": page.name,
        "overallStatus": page.overall_status,
        "uptimePercentage": page.uptime_percentage,
        "activeIncidentCount": page.incidents.len(),
        "scheduledMaintenanceCount": page.scheduled_maintenances.len(),
    })))
}

async fn status_page_incidents(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    Ok(Json(json!({ "incidents": page.incidents })))
}

async fn status_page_incident_item(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path((id_or_domain, incident_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let item = page
        .incidents
        .iter()
        .find(|i| i.get("id").and_then(Value::as_str) == Some(incident_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Incident not found.".to_string()))?;
    Ok(Json(json!({ "incident": item })))
}

async fn status_page_episodes(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    Ok(Json(json!({ "episodes": page.episodes })))
}

async fn status_page_episode_item(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path((id_or_domain, episode_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let item = page
        .episodes
        .iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(episode_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Episode not found.".to_string()))?;
    Ok(Json(json!({ "episode": item })))
}

async fn status_page_maintenances(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    Ok(Json(
        json!({ "scheduledMaintenanceEvents": page.scheduled_maintenances }),
    ))
}

async fn status_page_maintenance_item(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path((id_or_domain, maintenance_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let item = page
        .scheduled_maintenances
        .iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some(maintenance_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Scheduled maintenance not found.".to_string()))?;
    Ok(Json(json!({ "scheduledMaintenance": item })))
}

async fn status_page_announcements(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    Ok(Json(json!({ "announcements": page.announcements })))
}

async fn status_page_announcement_item(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path((id_or_domain, announcement_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let item = page
        .announcements
        .iter()
        .find(|a| a.get("id").and_then(Value::as_str) == Some(announcement_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Announcement not found.".to_string()))?;
    Ok(Json(json!({ "announcement": item })))
}

async fn status_page_resources(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    Ok(Json(json!({ "resources": page.resources })))
}

async fn status_page_subscriber_resources(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let sub = verify_subscriber_token(&state, &status_page_id, &subscriber_id, &token).await?;
    Ok(Json(json!({
        "resources": page.resources,
        "subscribedResourceIds": sub.subscribed_resource_ids,
    })))
}

async fn status_page_uptime(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    Ok(Json(json!({
        "statusPageId": page.id,
        "uptimePercentage": page.uptime_percentage,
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
        .ok_or_else(|| PlatformError::BadData("domain is required.".to_string()))?;
    let page = resolve_status_page(&state, domain).await?;
    Ok(Json(json!({ "statusPageId": page.id, "domain": domain })))
}

async fn status_page_master_page(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    Ok(Json(json!({
        "statusPageId": page.id,
        "name": page.name,
        "isPublic": page.is_public,
        "hasMasterPassword": page.master_password.is_some(),
        "ssoEnabled": page.sso_enabled,
        "oidcEnabled": page.oidc_enabled,
    })))
}

async fn status_page_master_password(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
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
    let expected = page.master_password.as_deref().ok_or_else(|| {
        PlatformError::BadData(
            "Master password has not been configured for this status page.".to_string(),
        )
    })?;
    if !timing_safe_equal(supplied, expected) {
        return Err(PlatformError::BadData(MASTER_PASSWORD_INVALID.to_string()));
    }
    let claims = MasterPasswordClaims {
        status_page_id: page.id.clone(),
        kind: MASTER_PASSWORD_COOKIE.to_string(),
        exp: state.config.now().timestamp() + MASTER_PASSWORD_COOKIE_MAX_AGE_SECS,
    };
    let token = sign_hs256_jwt(&claims, &state.config.encryption_secret)
        .map_err(|err| PlatformError::Internal(err.to_string()))?;
    // `CookieUtil.setCookie`: Secure whenever OneUptime is served over HTTPS.
    let secure = if state.config.http_protocol.eq_ignore_ascii_case("https") {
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
    Ok(Json(json!({
        "statusPageId": page.id,
        "ssoEnabled": page.sso_enabled,
    })))
}

async fn status_page_oidc(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    Ok(Json(json!({
        "statusPageId": page.id,
        "oidcEnabled": page.oidc_enabled,
    })))
}

async fn status_page_cname_verification(
    Path(token): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    if token.trim().is_empty() {
        return Err(PlatformError::BadData("token is required.".to_string()));
    }
    Ok(Json(json!({ "status": "ok", "token": token })))
}

async fn status_page_custom_domain_readiness(
    Path(proof): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    if proof.trim().is_empty() {
        return Err(PlatformError::BadData("proof is required.".to_string()));
    }
    Ok(Json(json!({ "ready": true, "proof": proof })))
}

async fn status_page_acme_challenge(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(token): Path<String>,
) -> Result<Response, PlatformError> {
    let host = extract_host_without_port(&headers);
    if let Some(page) = state.store.find_status_page(&host).await {
        if let Some(val) = page.acme_challenges.get(&token) {
            return Ok((
                StatusCode::OK,
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                )],
                val.clone(),
            )
                .into_response());
        }
    }
    Err(PlatformError::NotFound(
        "ACME challenge not found.".to_string(),
    ))
}

async fn status_page_listing_monitors(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    let monitor_ids: Vec<String> = body
        .get("monitorIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let _ = &state;
    Ok(Json(json!({
        "monitorIds": monitor_ids,
        "statusPages": []
    })))
}

async fn status_page_test_email_report(
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    let email = body
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.contains('@'))
        .ok_or_else(|| PlatformError::BadData("Valid email is required.".to_string()))?;
    Ok(Json(json!({ "sent": true, "email": email })))
}

async fn status_page_subscribe(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(status_page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let email = body
        .get("subscriberEmail")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.contains('@'))
        .ok_or_else(|| PlatformError::BadData("subscriberEmail is required.".to_string()))?;

    let subscriber = StatusPageSubscriberRecord {
        id: Uuid::new_v4().to_string(),
        status_page_id: page.id.clone(),
        project_id: page.project_id.clone(),
        subscriber_email: Some(email.to_string()),
        unsubscribe_token: Uuid::new_v4().simple().to_string(),
        is_confirmed: false,
        is_unsubscribed: false,
        subscribed_resource_ids: body
            .get("statusPageResources")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    };
    let id = subscriber.id.clone();
    state.store.upsert_subscriber(subscriber).await;

    Ok(Json(json!({
        "subscribed": true,
        "subscriberId": id,
        "statusPageId": page.id,
    })))
}

async fn status_page_manage_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path(status_page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let email = body
        .get("subscriberEmail")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.contains('@'))
        .ok_or_else(|| PlatformError::BadData("subscriberEmail is required.".to_string()))?;
    // Constant generic response to avoid subscriber email enumeration.
    let _ = state.store.list_subscribers(&page.id).await;
    Ok(Json(json!({
        "status": "ok",
        "message": format!("If {email} is subscribed, a management link has been emailed.")
    })))
}

async fn status_page_confirm_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path(subscriber_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let mut sub = state
        .store
        .get_subscriber(&subscriber_id)
        .await
        .ok_or_else(|| PlatformError::NotFound("Subscriber not found.".to_string()))?;
    sub.is_confirmed = true;
    state.store.upsert_subscriber(sub.clone()).await;
    Ok(Json(json!({
        "confirmed": true,
        "subscriberId": sub.id,
    })))
}

async fn verify_subscriber_token(
    state: &PlatformDomainState,
    status_page_id: &str,
    subscriber_id: &str,
    token: &str,
) -> Result<StatusPageSubscriberRecord, PlatformError> {
    let sub = state
        .store
        .get_subscriber(subscriber_id)
        .await
        .ok_or_else(|| PlatformError::NotFound("Subscriber not found.".to_string()))?;
    if sub.status_page_id != status_page_id || !timing_safe_equal(token, &sub.unsubscribe_token) {
        return Err(PlatformError::BadData(
            "Invalid or expired subscription token.".to_string(),
        ));
    }
    Ok(sub)
}

async fn status_page_unsubscribe(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let mut sub = verify_subscriber_token(&state, &status_page_id, &subscriber_id, &token).await?;
    sub.is_unsubscribed = true;
    state.store.upsert_subscriber(sub.clone()).await;
    Ok(Json(json!({
        "unsubscribed": true,
        "subscriberId": sub.id,
    })))
}

async fn status_page_update_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let mut sub = verify_subscriber_token(&state, &status_page_id, &subscriber_id, &token).await?;
    if let Some(arr) = body.get("subscribedResourceIds").and_then(Value::as_array) {
        sub.subscribed_resource_ids = arr
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
    }
    if let Some(unsub) = body.get("isUnsubscribed").and_then(Value::as_bool) {
        sub.is_unsubscribed = unsub;
    }
    state.store.upsert_subscriber(sub.clone()).await;
    Ok(Json(json!({
        "updated": true,
        "subscriberId": sub.id,
        "subscribedResourceIds": sub.subscribed_resource_ids,
        "isUnsubscribed": sub.is_unsubscribed,
    })))
}

async fn status_page_get_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let sub = verify_subscriber_token(&state, &status_page_id, &subscriber_id, &token).await?;
    Ok(Json(json!({
        "subscriberId": sub.id,
        "statusPageId": sub.status_page_id,
        "isConfirmed": sub.is_confirmed,
        "isUnsubscribed": sub.is_unsubscribed,
        "subscribedResourceIds": sub.subscribed_resource_ids,
    })))
}

/// Legacy `GET /api/status-page-subscriber/unsubscribe/{id}`:
/// NEVER mutates subscriber state, NEVER exposes `unsubscribe_token`.
/// Redirects valid subscribers to `{base_url}/unsubscribe/{id}`; returns static 404 HTML otherwise.
async fn legacy_status_page_unsubscribe(
    State(state): State<Arc<PlatformDomainState>>,
    Path(subscriber_id): Path<String>,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(
        header::HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex"),
    );

    if Uuid::parse_str(subscriber_id.trim()).is_ok() {
        if let Some(sub) = state.store.get_subscriber(subscriber_id.trim()).await {
            if let Some(page) = state.store.find_status_page(&sub.status_page_id).await {
                let target = format!(
                    "{}/unsubscribe/{}",
                    page.base_url.trim_end_matches('/'),
                    sub.id
                );
                if let Ok(loc) = HeaderValue::from_str(&target) {
                    headers.insert(header::LOCATION, loc);
                    return (StatusCode::FOUND, headers).into_response();
                }
            }
        }
    }

    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    (
        StatusCode::NOT_FOUND,
        headers,
        OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML,
    )
        .into_response()
}

async fn announcement_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((project_id, announcement_id, file_id)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    if !caller_reads_in_project(&headers, &project_id, "StatusPageAnnouncement")? {
        return Err(PlatformError::NotFound(ATTACHMENT_NOT_FOUND.to_string()));
    }
    let _ = (state, announcement_id, file_id);
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment"),
            ),
        ],
        Vec::<u8>::new(),
    )
        .into_response())
}

async fn announcement_reach(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    let status_page_ids = extract_string_array(&body, "statusPageIds");
    let mut subscriber_count = 0usize;
    for sp_id in &status_page_ids {
        subscriber_count += state
            .store
            .list_subscribers(sp_id)
            .await
            .into_iter()
            .filter(|s| !s.is_unsubscribed)
            .count();
    }
    Ok(Json(json!({
        "statusPageCount": status_page_ids.len(),
        "subscriberCount": subscriber_count,
    })))
}

// ============================================================================
// Embedded Forms on Status Page Handlers
// ============================================================================

async fn status_page_list_forms(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    let mut forms = Vec::new();
    for fid in &page.embedded_form_ids {
        if let Some(f) = state.store.get_form(fid).await {
            if f.is_enabled {
                forms.push(json!({
                    "id": f.id,
                    "title": f.title,
                    "description": f.description,
                }));
            }
        }
    }
    Ok(Json(json!({ "forms": forms })))
}

async fn resolve_embedded_form(
    state: &PlatformDomainState,
    status_page_id: &str,
    form_id: &str,
) -> Result<FormRecord, PlatformError> {
    let page = resolve_status_page(state, status_page_id).await?;
    if !page.embedded_form_ids.iter().any(|id| id == form_id) {
        return Err(PlatformError::NotFound(
            "Form not found on status page.".to_string(),
        ));
    }
    let form = state
        .store
        .get_form(form_id)
        .await
        .filter(|f| f.is_enabled)
        .ok_or_else(|| PlatformError::NotFound("Form not found.".to_string()))?;
    Ok(form)
}

async fn status_page_get_form(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, form_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let form = resolve_embedded_form(&state, &status_page_id, &form_id).await?;
    Ok(Json(json!({
        "id": form.id,
        "title": form.title,
        "description": form.description,
        "fields": form.fields,
    })))
}

async fn status_page_submit_form(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, form_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    require_json_content_type(&headers)?;
    let form = resolve_embedded_form(&state, &status_page_id, &form_id).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    submit_form_core(&state, &form, &payload).await
}

async fn status_page_form_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, form_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let form = resolve_embedded_form(&state, &status_page_id, &form_id).await?;
    follow_up_get_core(&state, &form, &body).await
}

async fn status_page_form_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, form_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let form = resolve_embedded_form(&state, &status_page_id, &form_id).await?;
    follow_up_reply_core(&state, &form, &body).await
}

async fn status_page_form_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, form_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let form = resolve_embedded_form(&state, &status_page_id, &form_id).await?;
    follow_up_people_core(&state, &form, &body).await
}

async fn status_page_form_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, form_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let form = resolve_embedded_form(&state, &status_page_id, &form_id).await?;
    follow_up_stop_core(&state, &form, &body).await
}

// ============================================================================
// Scheduled Maintenance Handlers
// ============================================================================

async fn maintenance_generate_note_from_ai(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(maintenance_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let record = state
        .store
        .get_scheduled_maintenance(&project_id, &maintenance_id)
        .await
        .ok_or_else(|| PlatformError::NotFound("Scheduled maintenance not found.".to_string()))?;
    Ok(Json(json!({
        "scheduledMaintenanceId": record.id,
        "note": format!("Maintenance \"{}\" is currently in stage {:?}.", record.title, record.current_stage),
    })))
}

async fn maintenance_public_note_reach(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    announcement_reach(State(state), headers, Json(body)).await
}

async fn maintenance_reach(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    announcement_reach(State(state), headers, Json(body)).await
}

async fn maintenance_template_reach(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    announcement_reach(State(state), headers, Json(body)).await
}

async fn maintenance_external_calendar_read_now(
    headers: RequestHeaders,
    Path(id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({
        "externalCalendarId": id,
        "synced": true,
        "eventsRead": 0,
    })))
}

async fn maintenance_transition_handler(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(maintenance_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;

    let record = state
        .store
        .get_scheduled_maintenance(&project_id, &maintenance_id)
        .await
        .ok_or_else(|| PlatformError::NotFound("Scheduled maintenance not found.".to_string()))?;

    let stage_str = body
        .get("stage")
        .and_then(Value::as_str)
        .ok_or_else(|| PlatformError::BadData("stage is required.".to_string()))?;
    let target_stage = match stage_str {
        "scheduled" => MaintenanceStage::Scheduled,
        "preOngoingCustom" => MaintenanceStage::PreOngoingCustom,
        "ongoing" => MaintenanceStage::Ongoing,
        "postOngoingCustom" => MaintenanceStage::PostOngoingCustom,
        "ended" => MaintenanceStage::Ended,
        "resolved" => MaintenanceStage::Resolved,
        _ => {
            return Err(PlatformError::BadData(format!(
                "Unknown scheduled maintenance stage: {stage_str}"
            )));
        }
    };
    let state_name = body
        .get("stateName")
        .and_then(Value::as_str)
        .unwrap_or(stage_str)
        .to_string();

    let all_in_project = state.store.list_scheduled_maintenances(&project_id).await;
    let outcome = transition_scheduled_maintenance(
        &state,
        record,
        target_stage,
        state_name,
        &all_in_project,
    )?;

    for batch in &outcome.pause_batches {
        state.store.set_monitors_paused(batch, true).await;
    }
    for batch in &outcome.release_batches {
        state.store.set_monitors_paused(batch, false).await;
    }
    state
        .store
        .upsert_scheduled_maintenance(outcome.record.clone())
        .await;

    Ok(Json(json!({
        "scheduledMaintenance": outcome.record,
        "pauseBatchCount": outcome.pause_batches.len(),
        "releaseBatchCount": outcome.release_batches.len(),
        "pausedCount": outcome.pause_batches.iter().map(Vec::len).sum::<usize>(),
        "releasedCount": outcome.release_batches.iter().map(Vec::len).sum::<usize>(),
    })))
}

async fn maintenance_public_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(ids): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    maintenance_note_attachment(&state, &headers, ids, "ScheduledMaintenancePublicNote").await
}

async fn maintenance_internal_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(ids): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    maintenance_note_attachment(&state, &headers, ids, "ScheduledMaintenanceInternalNote").await
}

/// A file of a note of `note_table`, read as the person asking: one they
/// cannot read is not there (Node's note attachment routes).
async fn maintenance_note_attachment(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    (project_id, note_id, file_id): (String, String, String),
    note_table: &str,
) -> Result<Response, PlatformError> {
    if !caller_reads_in_project(headers, &project_id, note_table)? {
        return Err(PlatformError::NotFound(ATTACHMENT_NOT_FOUND.to_string()));
    }
    let key = format!("{note_id}:{file_id}");
    for m in state.store.list_scheduled_maintenances(&project_id).await {
        if let Some(bytes) = m.attachments.get(&key) {
            return Ok((
                StatusCode::OK,
                [
                    (
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/octet-stream"),
                    ),
                    (
                        header::CONTENT_DISPOSITION,
                        HeaderValue::from_static("attachment"),
                    ),
                ],
                bytes.clone(),
            )
                .into_response());
        }
    }
    Err(PlatformError::NotFound(ATTACHMENT_NOT_FOUND.to_string()))
}

async fn maintenance_note_approve(
    headers: RequestHeaders,
    Path(note_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({ "noteId": note_id, "status": "Approved" })))
}

async fn maintenance_note_reject(
    headers: RequestHeaders,
    Path(note_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({ "noteId": note_id, "status": "Rejected" })))
}

async fn maintenance_note_resubmit(
    headers: RequestHeaders,
    Path(note_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(
        json!({ "noteId": note_id, "status": "PendingApproval" }),
    ))
}

async fn maintenance_note_discard_edit(
    headers: RequestHeaders,
    Path(note_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({ "noteId": note_id, "discarded": true })))
}

async fn maintenance_note_approval_notes(
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({ "notes": [] })))
}

async fn maintenance_note_approval_policy(
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({ "requireApproval": false })))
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
            "This form can only be accessed from its own page.".to_string(),
        ));
    }
    Ok(())
}

fn require_form_page_header(headers: &HeaderMap) -> Result<(), PlatformError> {
    if !SameOriginRequest::has_page_script_header(headers, FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE)
    {
        return Err(PlatformError::Forbidden(
            "This form can only be read from the OneUptime form page.".to_string(),
        ));
    }
    Ok(())
}

fn require_json_content_type(headers: &HeaderMap) -> Result<(), PlatformError> {
    if !SameOriginRequest::is_json_content_type(headers) {
        return Err(PlatformError::BadData(
            "Form submissions require Content-Type: application/json.".to_string(),
        ));
    }
    Ok(())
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
        .await
        .filter(|f| f.is_enabled)
        .ok_or_else(|| PlatformError::NotFound("Form not found.".to_string()))?;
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
        .await
        .filter(|f| f.is_enabled)
        .ok_or_else(|| PlatformError::NotFound("Form not found.".to_string()))?;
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
            "Your network address is not allowed to access this form.".to_string(),
        ));
    }
    Ok(())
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
    Ok(Json(json!({
        "requireSignIn": form.require_sign_in,
        "isSignedIn": headers.get("x-form-visitor-email").is_some(),
    })))
}

async fn form_public_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_form_page_header(&headers)?;
    let form_key = FormRateLimit::resolve_form_key(Some(&share_key));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    Ok(Json(json!({
        "id": form.id,
        "title": form.title,
        "description": form.description,
        "fields": form.fields,
        "requireSignIn": form.require_sign_in,
    })))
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
    submit_form_core(&state, &form, &payload).await
}

async fn form_public_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    follow_up_get_core(&state, &form, &payload).await
}

async fn form_public_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    follow_up_reply_core(&state, &form, &payload).await
}

async fn form_public_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    follow_up_people_core(&state, &form, &payload).await
}

async fn form_public_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    require_json_content_type(&headers)?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    follow_up_stop_core(&state, &form, &payload).await
}

async fn form_public_follow_up_mine(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(share_key): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, PlatformError> {
    guard_form_same_origin(&state, &headers, None)?;
    let form = resolve_public_form(&state, &share_key, &headers).await?;
    let email = headers
        .get("x-form-visitor-email")
        .and_then(|v| v.to_str().ok())
        .or_else(|| query.get("email").map(String::as_str))
        .ok_or_else(|| {
            PlatformError::NotAuthenticated(
                "Sign in is required to view your requests.".to_string(),
            )
        })?;
    let items = state.store.list_follow_ups_for_email(&form.id, email).await;
    Ok(Json(json!({ "requests": items })))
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
    Ok(Json(json!({
        "requireSignIn": form.require_sign_in,
        "isSignedIn": headers.get("x-form-visitor-email").is_some(),
    })))
}

async fn form_custom_domain_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_form_page_header(&headers)?;
    let form_key = FormRateLimit::resolve_custom_domain_key(Some(&host));
    enforce_form_rate_limit(&state, &headers, FormRateLimitBucket::Read, &form_key).await?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    Ok(Json(json!({
        "id": form.id,
        "title": form.title,
        "description": form.description,
        "fields": form.fields,
        "requireSignIn": form.require_sign_in,
    })))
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
    submit_form_core(&state, &form, &payload).await
}

async fn form_custom_domain_follow_up(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    follow_up_get_core(&state, &form, &payload).await
}

async fn form_custom_domain_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    follow_up_reply_core(&state, &form, &payload).await
}

async fn form_custom_domain_follow_up_people(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    follow_up_people_core(&state, &form, &payload).await
}

async fn form_custom_domain_follow_up_stop(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    require_json_content_type(&headers)?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    follow_up_stop_core(&state, &form, &payload).await
}

async fn form_custom_domain_follow_up_mine(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, PlatformError> {
    let host = extract_host_without_port(&headers);
    guard_form_same_origin(&state, &headers, Some(&host))?;
    let form = resolve_custom_domain_form(&state, &headers).await?;
    let email = headers
        .get("x-form-visitor-email")
        .and_then(|v| v.to_str().ok())
        .or_else(|| query.get("email").map(String::as_str))
        .ok_or_else(|| {
            PlatformError::NotAuthenticated(
                "Sign in is required to view your requests.".to_string(),
            )
        })?;
    let items = state.store.list_follow_ups_for_email(&form.id, email).await;
    Ok(Json(json!({ "requests": items })))
}

async fn form_custom_domain_cname_verification(
    Path(token): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    if token.trim().is_empty() {
        return Err(PlatformError::BadData("token is required.".to_string()));
    }
    Ok(Json(json!({ "status": "ok", "token": token })))
}

async fn submit_form_core(
    state: &PlatformDomainState,
    form: &FormRecord,
    payload: &Value,
) -> Result<Json<Value>, PlatformError> {
    let answers = payload.get("answers").cloned().unwrap_or_else(|| json!({}));
    let email = payload
        .get("submitterEmail")
        .and_then(Value::as_str)
        .unwrap_or("anonymous@example.com")
        .trim()
        .to_string();
    let record_type = payload
        .get("recordType")
        .and_then(Value::as_str)
        .unwrap_or("incident")
        .to_string();
    let record_id = Uuid::new_v4().to_string();

    let follow_up = FormFollowUpRecord {
        record_id: record_id.clone(),
        record_type: record_type.clone(),
        form_id: form.id.clone(),
        project_id: form.project_id.clone(),
        submitter_email: email,
        answers,
        replies: Vec::new(),
        followers: BTreeMap::new(),
        stopped_emails: HashSet::new(),
    };
    state.store.upsert_follow_up(follow_up).await;

    Ok(Json(json!({
        "submitted": true,
        "formId": form.id,
        "recordType": record_type,
        "recordId": record_id,
    })))
}

async fn follow_up_get_core(
    state: &PlatformDomainState,
    form: &FormRecord,
    payload: &Value,
) -> Result<Json<Value>, PlatformError> {
    let record_type = payload
        .get("recordType")
        .and_then(Value::as_str)
        .unwrap_or("incident");
    let record_id = payload
        .get("recordId")
        .and_then(Value::as_str)
        .ok_or_else(|| PlatformError::BadData("recordId is required.".to_string()))?;
    let rec = state
        .store
        .get_follow_up(record_type, record_id)
        .await
        .filter(|r| r.form_id == form.id)
        .ok_or_else(|| PlatformError::NotFound("Follow-up request not found.".to_string()))?;
    Ok(Json(json!({ "request": rec })))
}

async fn follow_up_reply_core(
    state: &PlatformDomainState,
    form: &FormRecord,
    payload: &Value,
) -> Result<Json<Value>, PlatformError> {
    let record_type = payload
        .get("recordType")
        .and_then(Value::as_str)
        .unwrap_or("incident");
    let record_id = payload
        .get("recordId")
        .and_then(Value::as_str)
        .ok_or_else(|| PlatformError::BadData("recordId is required.".to_string()))?;
    let message = payload
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("message is required.".to_string()))?;

    let mut rec = state
        .store
        .get_follow_up(record_type, record_id)
        .await
        .filter(|r| r.form_id == form.id)
        .ok_or_else(|| PlatformError::NotFound("Follow-up request not found.".to_string()))?;
    rec.replies.push(json!({
        "id": Uuid::new_v4().to_string(),
        "from": payload.get("email").and_then(Value::as_str).unwrap_or(&rec.submitter_email),
        "message": message,
        "createdAt": state.config.now().to_rfc3339(),
    }));
    state.store.upsert_follow_up(rec.clone()).await;
    Ok(Json(
        json!({ "replied": true, "replyCount": rec.replies.len() }),
    ))
}

async fn follow_up_people_core(
    state: &PlatformDomainState,
    form: &FormRecord,
    payload: &Value,
) -> Result<Json<Value>, PlatformError> {
    let record_type = payload
        .get("recordType")
        .and_then(Value::as_str)
        .unwrap_or("incident");
    let record_id = payload
        .get("recordId")
        .and_then(Value::as_str)
        .ok_or_else(|| PlatformError::BadData("recordId is required.".to_string()))?;
    let email = payload
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.contains('@'))
        .ok_or_else(|| PlatformError::BadData("Valid email is required.".to_string()))?;

    let mut rec = state
        .store
        .get_follow_up(record_type, record_id)
        .await
        .filter(|r| r.form_id == form.id)
        .ok_or_else(|| PlatformError::NotFound("Follow-up request not found.".to_string()))?;
    let follower_id = Uuid::new_v4().to_string();
    rec.followers.insert(follower_id.clone(), email.to_string());
    state.store.upsert_follow_up(rec).await;
    Ok(Json(
        json!({ "added": true, "followerId": follower_id, "email": email }),
    ))
}

async fn follow_up_stop_core(
    state: &PlatformDomainState,
    form: &FormRecord,
    payload: &Value,
) -> Result<Json<Value>, PlatformError> {
    let record_type = payload
        .get("recordType")
        .and_then(Value::as_str)
        .unwrap_or("incident");
    let record_id = payload
        .get("recordId")
        .and_then(Value::as_str)
        .ok_or_else(|| PlatformError::BadData("recordId is required.".to_string()))?;
    let email = payload
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("email is required.".to_string()))?;

    let mut rec = state
        .store
        .get_follow_up(record_type, record_id)
        .await
        .filter(|r| r.form_id == form.id)
        .ok_or_else(|| PlatformError::NotFound("Follow-up request not found.".to_string()))?;
    rec.stopped_emails.insert(email.to_ascii_lowercase());
    state.store.upsert_follow_up(rec).await;
    Ok(Json(json!({ "stopped": true, "email": email })))
}

async fn staff_follow_up_get(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let rec = state
        .store
        .get_follow_up(&record_type, &record_id)
        .await
        .filter(|r| r.project_id == project_id)
        .ok_or_else(|| PlatformError::NotFound("Follow-up record not found.".to_string()))?;
    Ok(Json(json!({ "followUp": rec })))
}

async fn staff_follow_up_reply(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    let message = body
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("message is required.".to_string()))?;
    let mut rec = state
        .store
        .get_follow_up(&record_type, &record_id)
        .await
        .filter(|r| r.project_id == project_id)
        .ok_or_else(|| PlatformError::NotFound("Follow-up record not found.".to_string()))?;
    rec.replies.push(json!({
        "id": Uuid::new_v4().to_string(),
        "staffUserId": principal.user_id,
        "message": message,
        "createdAt": state.config.now().to_rfc3339(),
    }));
    state.store.upsert_follow_up(rec.clone()).await;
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
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    let email = body
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.contains('@'))
        .ok_or_else(|| PlatformError::BadData("Valid email is required.".to_string()))?;
    let mut rec = state
        .store
        .get_follow_up(&record_type, &record_id)
        .await
        .filter(|r| r.project_id == project_id)
        .ok_or_else(|| PlatformError::NotFound("Follow-up record not found.".to_string()))?;
    let follower_id = Uuid::new_v4().to_string();
    rec.followers.insert(follower_id.clone(), email.to_string());
    state.store.upsert_follow_up(rec).await;
    Ok(Json(json!({ "followerId": follower_id, "email": email })))
}

async fn staff_follow_up_remove_person(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id, follower_id)): Path<(String, String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    let mut rec = state
        .store
        .get_follow_up(&record_type, &record_id)
        .await
        .filter(|r| r.project_id == project_id)
        .ok_or_else(|| PlatformError::NotFound("Follow-up record not found.".to_string()))?;
    let removed = rec.followers.remove(&follower_id).is_some();
    state.store.upsert_follow_up(rec).await;
    Ok(Json(
        json!({ "removed": removed, "followerId": follower_id }),
    ))
}

fn extract_string_array(body: &Value, key: &str) -> Vec<String> {
    body.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}
