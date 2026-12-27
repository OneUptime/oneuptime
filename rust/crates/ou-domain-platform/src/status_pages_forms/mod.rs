//! Wave 5: `StatusPageAPI`, `StatusPageSubscriberAPI`, `StatusPageAnnouncementAPI`,
//! `ScheduledMaintenanceAPI` (forward-only stages & batched monitor pause/release),
//! `FormAPI` (share-key & custom-domain public routes, foreign-page origin guard, JSON body
//! enforcement, separate read/submit rate limits), and `FormFollowUpRecordAPI`.

mod embedded_and_maintenance;
mod follow_up_people;
mod follow_up_records;
mod follow_up_reply;
mod form_submission_automations;
mod form_submit_and_follow_up;
mod staff_follow_up;
mod status_pages;
mod status_pages_items;

pub use embedded_and_maintenance::*;
use follow_up_people::*;
use follow_up_records::*;
pub use follow_up_records::{
    notify_form_followers_of_state_change, tell_form_followers_of_state_change,
    FormFollowUpStateChangeInput, FORM_FOLLOW_UP_RECORD_GONE_MESSAGE,
};
use follow_up_reply::*;
pub use form_submission_automations::FormAutomations;
use form_submission_automations::*;
use form_submit_and_follow_up::*;
use staff_follow_up::*;
pub use status_pages::*;
pub use status_pages_items::*;

use crate::custom_domain_readiness;
use crate::state::PlatformDomainState;
use crate::status_page_content;
use crate::status_page_reach;
use crate::status_page_subscribers;
use axum::routing::{get, post, put};
use axum::Router;
use std::sync::Arc;

// ============================================================================
// Constants
// ============================================================================

/// A project attachment that is not there, or not the reader's (Node's words).
pub(super) const ATTACHMENT_NOT_FOUND: &str = "Attachment not found";

/// Exact static HTML returned by legacy `GET /status-page-subscriber/unsubscribe/:id`
/// when the subscriber ID is invalid or unknown (never echoes request input).
pub const OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML: &str = "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\" /><meta name=\"robots\" content=\"noindex\" /><meta name=\"referrer\" content=\"no-referrer\" /><title>Unsubscribe link out of date</title></head><body><p>This unsubscribe link is out of date. To unsubscribe, use the unsubscribe link at the bottom of a recent message from the status page.</p></body></html>";

/// Header required on public form GET reads (`FormPublic.ts`).
pub const FORM_PAGE_HEADER: &str = "x-oneuptime-form";
/// Required value for `FORM_PAGE_HEADER`.
pub const FORM_PAGE_HEADER_VALUE: &str = "1";

// ============================================================================
// Router Mounting
// ============================================================================

/// Builds all `/api` routes for Status Pages, Scheduled Maintenance, and Forms.
pub fn api_routes() -> Router<Arc<PlatformDomainState>> {
    status_page_api_routes().merge(maintenance_and_form_api_routes())
}

fn status_page_api_routes() -> Router<Arc<PlatformDomainState>> {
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
        .route(
            "/status-page/undelivered-report/{statusPageId}",
            get(crate::status_page_undelivered_report::get_status_page_undelivered_report),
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
}

fn maintenance_and_form_api_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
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
